use super::*;

type ProviderProcessRemovalResult = (
    String,
    Result<(bool, Option<String>), crate::error::DaemonError>,
);

pub(crate) struct AgentOutputSeenAck {
    pub(crate) session: crate::session::RuntimeSession,
    pub(crate) changed: bool,
}

impl KernelRuntimeState {
    pub(crate) async fn create_session_response(
        &self,
        mut request: crate::session::CreateSessionRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // Every session-create path (local, sliced, remote) starts from here:
        // the first agent gets a real provider, never the `default` placeholder.
        let mut defaults = request.agent_defaults.take().unwrap_or_default();
        defaults.provider = crate::account_profile::resolve_placeholder_provider(
            &self.owned.config_projection.snapshot(),
            &self.owned.provider_account_profiles,
            &request.owner_user_id,
            &defaults.provider,
        );
        request.agent_defaults = Some(defaults);
        request.kernel_ref = self.settle_kernel_ref(request.kernel_ref.take()).await?;
        let slice_ref = request.slice_ref.clone();
        let kernel_ref = request.kernel_ref.clone();
        let setup = request.setup.clone();
        if setup.is_some() && (slice_ref.is_some() || kernel_ref.is_some()) {
            return Err(DaemonError::LocalTransport {
                operation: "session.create",
                message: "room setup runs on this kernel's own folder; create the Room on the kernel that holds the folder".to_string(),
            });
        }
        if request.no_default_agent && setup.is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "session.create",
                message: "no_default_agent cannot be combined with room setup; setup runs on the Room's default agent".to_string(),
            });
        }
        if request.no_default_agent && (slice_ref.is_some() || kernel_ref.is_some()) {
            return Err(DaemonError::LocalTransport {
                operation: "session.create",
                message: "no_default_agent cannot be combined with slice_ref or kernel_ref; create the Room without a default agent and spawn the placed agent instead".to_string(),
            });
        }
        if request.metaagent {
            return Err(DaemonError::LocalTransport {
                operation: "session.create",
                message: "creating separate metaagents is deprecated; create a regular session and send `/meta <task>` to enter meta mode".to_string(),
            });
        }
        let slice_admission = self
            .guard_slice_execution(
                None,
                [(slice_ref.as_deref(), kernel_ref.as_deref())],
                "session.create",
            )
            .await?;
        let [slice_ref] = slice_admission.slice_ids.as_slice() else {
            return Err(DaemonError::InternalInvariant {
                operation: "session.create",
                message: "slice admission target count mismatch".to_string(),
            });
        };
        let slice_ref = slice_ref.clone();
        if slice_ref.is_none() && kernel_ref.is_none() {
            let base_worktree = request.worktree_id.clone();
            let placed = request.worktree_placement.is_some();
            request = prepare_local_session_worktree_placement(request)?;
            if placed {
                self.copy_environment_files_into_worktree(
                    std::path::Path::new(&base_worktree),
                    std::path::Path::new(&request.worktree_id),
                )?;
            }
        }
        request = canonicalize_session_workspace(request);
        let existing_project_ids = self
            .owned
            .session_store
            .durable_projects()
            .into_iter()
            .map(|project| project.id().to_string())
            .collect::<std::collections::BTreeSet<_>>();
        if matches!(
            request.project_selection,
            crate::session::SessionProjectSelection::Default
        ) {
            let name = crate::runtime::workspace_git_common::workspace_display_label(
                &request.workspace_id,
            );
            request = request.with_default_project_name_hint(name);
        }
        if let Some(slice_ref) = slice_ref.as_deref() {
            let slice = self
                .ensure_slice_worktree_scope(slice_ref, &request.workspace_id, &request.worktree_id)
                .await?;
            request = codex_linux_slice_live_sync_request(request, &slice)?;
            self.wait_for_slice_worker_ready(slice_ref, session_request_provider(&request))
                .await?;
        }
        let (response, mut unpublished_session) = if let Some(slice_ref) = slice_ref.as_deref() {
            let worker_kernel_ref = self.resolve_slice_worker_kernel_ref(slice_ref).await?;
            let (response, guard) = self
                .create_sliced_session_response(request, worker_kernel_ref)
                .await?;
            (response, Some(guard))
        } else if let Some(kernel_ref) = kernel_ref {
            let (response, guard) = self
                .create_remote_session_response(request, kernel_ref)
                .await?;
            (response, Some(guard))
        } else {
            (self.owned.create_session_response(request)?, None)
        };
        let published = self
            .publish_created_session_response(
                &response,
                slice_ref,
                &existing_project_ids,
                unpublished_session.as_mut(),
            )
            .await;
        if let (
            LocalDaemonResponse::SessionCreated {
                session,
                agent: Some(agent),
                ..
            },
            Some(setup),
        ) = (&response, setup)
        {
            if published.is_ok() {
                self.spawn_room_setup(session.id(), agent.id(), setup);
            } else {
                self.owned.room_setup.clear(session.id())?;
            }
        }
        published?;
        if let Some(guard) = unpublished_session.as_mut() {
            guard.publish();
        }
        Ok(response)
    }

    async fn publish_created_session_response(
        &self,
        response: &LocalDaemonResponse,
        slice_ref: Option<String>,
        existing_project_ids: &std::collections::BTreeSet<String>,
        mut unpublished_session: Option<&mut UnpublishedSessionGuard>,
    ) -> Result<(), DaemonError> {
        let mut publication_progress = UnpublishedSessionPublicationProgress::default();
        let publication = async {
            if let LocalDaemonResponse::SessionCreated { session, agent, .. } = response {
                let project = if session.is_hidden() {
                    None
                } else {
                    Some(self.owned.session_store.get_project(session.project_id())?)
                };
                if let Some(project) = project.as_ref() {
                    self.owned.durable_state_store.append_event(
                        if existing_project_ids.contains(project.id()) {
                            "project.updated"
                        } else {
                            "project.created"
                        },
                        Some(project.id().to_string()),
                        serde_json::json!({ "project": project }),
                    )?;
                    publication_progress.project_created =
                        !existing_project_ids.contains(project.id());
                }
                if let (Some(slice_ref), Some(agent)) = (slice_ref, agent.as_ref()) {
                    let session_id = session.id().to_string();
                    let agent_id = agent.id().to_string();
                    let slice = self
                        .with_app_side_effect(move |app| {
                            app.slices().attach_agent(
                                &slice_ref,
                                &session_id,
                                &agent_id,
                                crate::session::unix_epoch_ms(),
                            )
                        })
                        .await?;
                    self.owned.durable_state_store.append_event(
                        "slice.updated",
                        Some(slice.id.clone()),
                        serde_json::json!({ "slice": &slice }),
                    )?;
                }
                let mut payload = serde_json::json!({
                    "session": session,
                });
                if let Some(agent) = agent {
                    payload["default_agent"] = serde_json::json!(agent);
                }
                if let Some(project) = project {
                    payload["project"] = serde_json::json!(project);
                }
                self.owned.durable_state_store.append_event(
                    "session.created",
                    Some(session.id().to_string()),
                    payload,
                )?;
            }
            Ok::<(), DaemonError>(())
        }
        .await;
        if let Err(error) = publication {
            if let Some(guard) = unpublished_session.as_mut() {
                self.rollback_unpublished_session(guard, publication_progress)
                    .await;
            }
            return Err(error);
        }
        Ok(())
    }

    async fn create_remote_session_response(
        &self,
        mut request: crate::session::CreateSessionRequest,
        worker_kernel_ref: String,
    ) -> Result<(LocalDaemonResponse, UnpublishedSessionGuard), DaemonError> {
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create remote session started",
            serde_json::json!({
                "workspace_id": request.workspace_id,
                "worktree_id": request.worktree_id,
                "worker_kernel_ref": worker_kernel_ref,
                "has_alias": request.alias.as_ref().is_some_and(|alias| !alias.trim().is_empty()),
                "has_agent_defaults": request.agent_defaults.is_some(),
            }),
        );
        let worktree_placement = request.worktree_placement.clone();
        request.kernel_ref = None;
        request.worktree_placement = None;
        let mut session =
            SessionStateOwner::new(self.owned.session_store.clone()).create_session(request)?;
        let mut unpublished_session =
            UnpublishedSessionGuard::new(&self.owned.session_store, session.id());
        let mut agent_request =
            session::agent_request_from_session_defaults(&session, Some(session.owner_user_id()))
                .with_worktree(session.worktree_id())
                .with_kernel(worker_kernel_ref);
        if let Some(placement) = worktree_placement {
            agent_request = agent_request.with_worktree_placement(placement);
        }
        let agent = self.spawn_agent(agent_request).await?;
        unpublished_session.track_agent(&agent);
        let focused = self
            .owned
            .session_store
            .write()
            .set_focused_agent(session.id(), Some(agent.id().to_string()));
        let initialized = focused.and_then(|_| self.owned.session_snapshot(session.id()));
        session = match initialized {
            Ok(session) => session,
            Err(error) => {
                self.rollback_unpublished_session(
                    &mut unpublished_session,
                    UnpublishedSessionPublicationProgress::default(),
                )
                .await;
                return Err(error);
            }
        };
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create remote session completed",
            serde_json::json!({
                "session_id": session.id(),
                "agent_id": agent.id(),
                "agent_count": session.agents().len(),
            }),
        );
        Ok((
            LocalDaemonResponse::SessionCreated {
                session,
                agent: Some(agent),
                event_subscription_error: None,
            },
            unpublished_session,
        ))
    }

    async fn wait_for_slice_worker_ready(
        &self,
        slice_ref: &str,
        provider: Option<&str>,
    ) -> Result<(), DaemonError> {
        const ATTEMPTS: usize = 40;
        const DELAY_MS: u64 = 250;
        for attempt in 0..ATTEMPTS {
            let slice = self.resolve_slice(slice_ref)?;
            if slice_worker_ready(&slice, provider) {
                return Ok(());
            }
            if attempt == 0 {
                crate::logging::info_with_fields(
                    "daemon.kernel_session",
                    "slice worker warming up",
                    serde_json::json!({
                        "slice_ref": slice_ref,
                        "provider": provider,
                        "worker_kernel_id": slice.worker_kernel_id,
                        "providers": slice.providers,
                    }),
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(DELAY_MS)).await;
        }
        let slice = self.resolve_slice(slice_ref)?;
        Err(DaemonError::LocalTransport {
            operation: "session.create",
            message: format!(
                "slice worker warming up timed out for `{}`; worker={}, providers={}",
                slice.name,
                slice.worker_kernel_id.as_deref().unwrap_or("missing"),
                if slice.providers.is_empty() {
                    "missing".to_string()
                } else {
                    slice.providers.join(",")
                }
            ),
        })
    }

    async fn create_sliced_session_response(
        &self,
        mut request: crate::session::CreateSessionRequest,
        worker_kernel_ref: String,
    ) -> Result<(LocalDaemonResponse, UnpublishedSessionGuard), DaemonError> {
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create sliced session started",
            serde_json::json!({
                "workspace_id": request.workspace_id,
                "worktree_id": request.worktree_id,
                "slice_ref": request.slice_ref,
                "worker_kernel_ref": worker_kernel_ref,
                "has_alias": request.alias.as_ref().is_some_and(|alias| !alias.trim().is_empty()),
                "has_agent_defaults": request.agent_defaults.is_some(),
            }),
        );
        let worktree_placement = request.worktree_placement.clone();
        request.slice_ref = None;
        request.kernel_ref = None;
        request.worktree_placement = None;
        let mut session =
            SessionStateOwner::new(self.owned.session_store.clone()).create_session(request)?;
        let mut unpublished_session =
            UnpublishedSessionGuard::new(&self.owned.session_store, session.id());
        let mut agent_request =
            session::agent_request_from_session_defaults(&session, Some(session.owner_user_id()))
                .with_worktree(session.worktree_id())
                .with_kernel(worker_kernel_ref);
        if let Some(placement) = worktree_placement {
            agent_request = agent_request.with_worktree_placement(placement);
        }
        let agent = self.spawn_agent(agent_request).await?;
        unpublished_session.track_agent(&agent);
        let focused = self
            .owned
            .session_store
            .write()
            .set_focused_agent(session.id(), Some(agent.id().to_string()));
        let initialized = focused.and_then(|_| self.owned.session_snapshot(session.id()));
        session = match initialized {
            Ok(session) => session,
            Err(error) => {
                self.rollback_unpublished_session(
                    &mut unpublished_session,
                    UnpublishedSessionPublicationProgress::default(),
                )
                .await;
                return Err(error);
            }
        };
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create sliced session completed",
            serde_json::json!({
                "session_id": session.id(),
                "agent_id": agent.id(),
                "agent_count": session.agents().len(),
            }),
        );
        Ok((
            LocalDaemonResponse::SessionCreated {
                session,
                agent: Some(agent),
                event_subscription_error: None,
            },
            unpublished_session,
        ))
    }

    async fn rollback_unpublished_session(
        &self,
        guard: &mut UnpublishedSessionGuard,
        publication: UnpublishedSessionPublicationProgress,
    ) {
        if let Some((agent_id, owner_user_id)) = guard.take_agent() {
            if let Err(error) = self.destroy_agent(&agent_id, &owner_user_id).await {
                crate::logging::warn_with_fields(
                    "daemon.kernel_session",
                    "failed to destroy agent while rolling back unpublished session",
                    serde_json::json!({
                        "session_id": guard.session_id(),
                        "agent_id": agent_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        if let Ok(session) = guard.store.get_session(guard.session_id()) {
            if let Err(error) = self.detach_session_slices(&session).await {
                crate::logging::warn_with_fields(
                    "daemon.kernel_session",
                    "failed to detach slices while rolling back unpublished session",
                    serde_json::json!({
                        "session_id": guard.session_id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
        match guard.rollback_store() {
            Ok((_, removed_project)) => {
                if publication.project_created {
                    if let Some(project) = removed_project {
                        if let Err(error) =
                            self.append_project_durable_event("project.deleted", &project)
                        {
                            crate::logging::warn_with_fields(
                                "daemon.kernel_session",
                                "failed to compensate unpublished project creation",
                                serde_json::json!({
                                    "session_id": guard.session_id(),
                                    "project_id": project.id(),
                                    "error": error.to_string(),
                                }),
                            );
                        }
                    }
                }
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.kernel_session",
                    "failed to delete unpublished session from runtime state",
                    serde_json::json!({
                        "session_id": guard.session_id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    pub(crate) async fn attach(
        &self,
        request: crate::attachment::AttachRequest,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        let attachment = self.owned.attach(request)?;
        self.refresh_kernel_browser_audience(&attachment).await?;
        let runtime_state = self.clone();
        let app = Arc::clone(&self.app);
        let session_id = attachment.session_id().to_string();
        tokio::spawn(async move {
            crate::runtime::external_provider_session_control::refresh_attached_external_provider_histories_for_session(
                &app,
                Some(&runtime_state),
                &session_id,
            )
            .await;
            if let Err(error) = runtime_state.owned.session_snapshot(&session_id) {
                crate::logging::warn_with_fields(
                    "daemon.external_provider_sessions",
                    "failed to refresh session projection after external provider attach catch-up",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
            }
        });
        Ok(attachment)
    }

    pub(crate) async fn detach(
        &self,
        attachment_id: &str,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        let attachment = self.detach_attachment(attachment_id)?;
        self.refresh_kernel_browser_audience(&attachment).await?;
        Ok(attachment)
    }

    pub(crate) fn detach_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        self.owned.detach(attachment_id)
    }

    pub(crate) async fn focus_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self
            .owned
            .focus_agent(session_id, agent_id, caller_user_id)?;
        // The focus agent gets the App of the Room's focused App Tab.
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        self.bind_foreground_app(session_id).await;
        Ok(agent)
    }

    pub(crate) async fn acknowledge_agent_output_seen(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<AgentOutputSeenAck, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let (session, changed) = {
            // Read, mutate, and replace while holding one write guard. The previous
            // clone -> durable append -> restore sequence could overwrite a provider
            // or workflow transition that landed while the large session snapshot
            // was being serialized.
            let mut sessions = self.owned.session_store.write();
            let mut session = sessions.get_session(session_id)?;
            let member_user_id = self
                .owned
                .room_member_user_id_in(session.owner_user_id(), caller_user_id);
            if !self.owned.can_view_agent_trace_owned_by(
                &session,
                caller_user_id,
                agent.owner_user_id(),
            ) {
                return Err(DaemonError::OwnershipAccessDenied {
                    user_id: caller_user_id.to_string(),
                    owner_user_id: agent.owner_user_id().to_string(),
                    resource: agent_id.to_string(),
                    operation: "acknowledge agent output",
                });
            }
            let changed = session.acknowledge_agent_output_seen(&member_user_id, agent_id);
            if changed {
                session.touch();
                sessions.restore_session(session.clone());
            }
            (session, changed)
        };
        if !changed {
            return Ok(AgentOutputSeenAck { session, changed });
        }
        self.append_session_durable_event(
            "session.updated",
            &session,
            "agent_output_seen_acknowledged",
        )
        .await?;
        Ok(AgentOutputSeenAck {
            session: self.owned.session_snapshot(session_id)?,
            changed,
        })
    }

    pub(crate) async fn cycle_agent_focus(
        &self,
        session_id: &str,
        caller_user_id: &str,
    ) -> Result<Option<crate::agent::AgentInstance>, DaemonError> {
        let agent = self.owned.cycle_agent_focus(session_id, caller_user_id)?;
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        self.bind_foreground_app(session_id).await;
        Ok(agent)
    }

    pub(crate) async fn alias_session(
        &self,
        session_id: &str,
        alias: String,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.owned.alias_session(session_id, alias)
    }

    pub(crate) async fn spawn_agent(
        &self,
        mut request: crate::agent::CreateAgentRequest,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        request.works_for_a_guest |= self.is_carried_out_elevated_for_a_guest();
        request.kernel_ref = self.settle_kernel_ref(request.kernel_ref.take()).await?;
        if request.kernel_ref.is_none() {
            self.check_child_directory(&request)?;
            let (request, checkout) = self.prepare_local_agent_worktree_placement(request)?;
            #[cfg(test)]
            crate::agent::authority_limit::run_hook_before_spawn_commit(&request.session_id);
            return match self.owned.spawn_agent(request) {
                Ok(agent) => {
                    self.record_spawned_worktree_base(agent.id(), checkout.as_ref());
                    Ok(agent)
                }
                Err(error) => Err(self.discard_unused_checkouts(checkout, error)),
            };
        }
        let worker_ref = request.kernel_ref.clone().unwrap_or_default();
        self.prepare_claude_login_for_worker(&request, &worker_ref)
            .await?;
        if worker_ref.trim() == self.owned.config_projection.snapshot().daemon_id {
            return self
                .with_app_side_effect(|app| {
                    crate::app::KernelSessionService::new(app)
                        .spawn_agent_authorized(request, &|| {
                            self.authorize_current_external_command()
                        })
                })
                .await;
        }
        // A caller that goes away must not leave an agent on the worker that no Room has.
        let state = self.clone();
        tokio::spawn(Box::pin(async move {
            state.place_agent_on_worker(request, &worker_ref).await
        }))
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "agent.spawn",
            message: format!("placing the agent on its worker failed: {error}"),
        })?
    }

    /// The worker may be waiting for this kernel at the same moment, so the app lock is free
    /// while it answers.
    async fn place_agent_on_worker(
        &self,
        request: crate::agent::CreateAgentRequest,
        worker_ref: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let (obligation, mut plan) = self
            .with_authorized_app_side_effect(|app| {
                crate::app::KernelSessionService::new(app).begin_remote_spawn(request, worker_ref)
            })
            .await?;
        let authorizer = self.clone();
        plan.authorizer = Arc::new(move || authorizer.authorize_current_external_command());
        let placed = Box::pin(plan.execute()).await;
        let (result, unused) = self
            .with_app_side_effect(|app| {
                let (agent, unused) = match placed {
                    Ok(placed) => match self
                        .authorize_current_external_command()
                        .and_then(|()| app.commit_remote_agent_spawn(&placed))
                    {
                        Ok(agent) => (Ok(agent), None),
                        Err(refusal) => {
                            let refused = crate::app::KernelSessionService::new(app)
                                .refuse_placed_spawn(obligation.as_deref(), refusal);
                            return (refused, Some(placed));
                        }
                    },
                    Err(error) => (Err(error), None),
                };
                let result = crate::app::KernelSessionService::new(app).finish_remote_spawn(
                    obligation.as_deref(),
                    worker_ref,
                    agent,
                );
                (result, unused)
            })
            .await;
        if let Some(unused) = unused {
            Box::pin(unused.release()).await;
        }
        result
    }

    /// A sub-agent's explicit folder stays in its parent's folders or Git repository (A5).
    fn check_child_directory(
        &self,
        request: &crate::agent::CreateAgentRequest,
    ) -> Result<(), DaemonError> {
        let Some(edge) = request.parent_agent_id.as_ref() else {
            return Ok(());
        };
        let parent = self.owned.agent_store.get_agent(edge.agent_id())?;
        let source = self.owned.session_store.get_session(parent.session_id())?;
        if parent.session_id() != request.session_id {
            let target = self.owned.session_store.get_session(&request.session_id)?;
            for directory in [target.workspace_id(), target.worktree_id()] {
                crate::agent::authority_limit::check_directory(&parent, &source, directory)?;
            }
        } else if let Some(directory) = request.worktree_id.as_deref() {
            crate::agent::authority_limit::check_directory(&parent, &source, directory)?;
        }
        Ok(())
    }

    /// The checkout made for a spawn that failed before any agent was registered leaves nothing
    /// behind. A failure after the agent was registered (its event or dispatch receipt) keeps it.
    /// What cannot be removed is named in the refusal that is returned.
    pub(super) fn discard_unused_checkouts(
        &self,
        checkouts: impl IntoIterator<Item = crate::git_worktree_placement::PreparedWorktree>,
        error: DaemonError,
    ) -> DaemonError {
        let agents = self.owned.agent_store.list_agents();
        let leftover = checkouts
            .into_iter()
            .filter_map(|checkout| checkout.discard_unless_used(&agents, "agent.spawn"))
            .collect();
        crate::git_worktree_placement::with_leftover(error, leftover)
    }

    /// Makes the checkout a spawn asks for. The checkout is returned so the caller removes it if
    /// the agent is then refused.
    pub(super) fn prepare_local_agent_worktree_placement(
        &self,
        mut request: crate::agent::CreateAgentRequest,
    ) -> Result<
        (
            crate::agent::CreateAgentRequest,
            Option<crate::git_worktree_placement::PreparedWorktree>,
        ),
        DaemonError,
    > {
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let base_worktree = request
            .worktree_id
            .as_deref()
            .unwrap_or_else(|| session.worktree_id());
        crate::git_worktree_placement::preflight_existing_absolute_directory(
            base_worktree,
            "worktree_id",
            "agent.spawn",
        )?;
        let Some(placement) = request.worktree_placement.take() else {
            return Ok((request, None));
        };
        let parent = request
            .parent_agent_id
            .as_ref()
            .and_then(|parent| self.owned.agent_store.get_agent(parent.agent_id()).ok());
        let resolved = crate::git_worktree_placement::prepare_git_worktree_checked(
            &placement,
            std::path::Path::new(base_worktree),
            request.worktree_id.as_deref(),
            "agent.spawn",
            |target| match &parent {
                Some(parent) => crate::agent::authority_limit::check_directory_to_create(
                    parent,
                    &session,
                    target,
                    std::path::Path::new(base_worktree),
                ),
                None => Ok(()),
            },
        )?;
        if let Err(error) = self.copy_environment_files_into_worktree(
            std::path::Path::new(base_worktree),
            std::path::Path::new(&resolved.path),
        ) {
            return Err(self.discard_unused_checkouts([resolved], error));
        }
        request.worktree_id = Some(resolved.path.clone());
        Ok((request, Some(resolved)))
    }

    pub(crate) async fn resolve_slice_worker_kernel_ref(
        &self,
        slice_ref: &str,
    ) -> Result<String, DaemonError> {
        let slice_ref = slice_ref.to_string();
        self.with_app_side_effect(move |app| app.slices().resolve_worker_kernel_ref(&slice_ref))
            .await
    }

    pub(crate) async fn ensure_slice_worktree_scope(
        &self,
        slice_ref: &str,
        workspace_id: &str,
        worktree_id: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice_ref = slice_ref.to_string();
        let workspace_id = workspace_id.to_string();
        let worktree_id = worktree_id.to_string();
        self.with_app_side_effect(move |app| {
            app.slices()
                .ensure_worktree_scope(&slice_ref, Some(&workspace_id), Some(&worktree_id))
        })
        .await
    }

    pub(crate) async fn attach_slice_agent(
        &self,
        slice_ref: &str,
        session_id: &str,
        agent_id: &str,
    ) -> Result<crate::slice::SliceRecord, DaemonError> {
        let slice_ref = slice_ref.to_string();
        let session_id = session_id.to_string();
        let agent_id = agent_id.to_string();
        let slice = self
            .with_app_side_effect(move |app| {
                app.slices().attach_agent(
                    &slice_ref,
                    &session_id,
                    &agent_id,
                    crate::session::unix_epoch_ms(),
                )
            })
            .await?;
        self.owned.durable_state_store.append_event(
            "slice.updated",
            Some(slice.id.clone()),
            serde_json::json!({ "slice": &slice }),
        )?;
        Ok(slice)
    }

    pub(crate) async fn attach_slice_agents(
        &self,
        attachments: Vec<crate::slice::SliceAgentAttachment>,
    ) -> Result<Vec<crate::slice::SliceRecord>, DaemonError> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }
        let slices = self
            .with_app_side_effect(move |app| {
                app.slices()
                    .attach_agents(attachments, crate::session::unix_epoch_ms())
            })
            .await?;
        for slice in &slices {
            self.owned.durable_state_store.append_event(
                "slice.updated",
                Some(slice.id.clone()),
                serde_json::json!({ "slice": slice }),
            )?;
        }
        Ok(slices)
    }

    pub(crate) async fn move_agent_to_remote(
        &self,
        session_id: &str,
        agent_ref: &str,
        machine_ref: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let local_agent =
            self.owned
                .ensure_agent_ref_owner(agent_ref, caller_user_id, "move agent to remote")?;
        if self
            .owned
            .durable_state_store
            .agent_deadline(session_id, local_agent.id())?
            .is_some()
        {
            return Err(DaemonError::MachineRequest { code: "agent_deadline_requires_executor".into(), message: "an agent with a agent deadline must stay on its executing kernel; start a new agent on the worker".into() });
        }
        let slice_admission = self
            .guard_slice_execution(
                Some(session_id),
                [(None, Some(machine_ref))],
                "agent.move_remote",
            )
            .await?;
        let [target_slice_id] = slice_admission.slice_ids.as_slice() else {
            return Err(DaemonError::InternalInvariant {
                operation: "agent.move_remote",
                message: "slice admission target count mismatch".to_string(),
            });
        };
        let target_slice_id = target_slice_id.clone();
        let worker_ref = match target_slice_id.as_deref() {
            Some(slice_id) => self.resolve_slice_worker_kernel_ref(slice_id).await?,
            None => machine_ref.to_string(),
        };
        self.move_agent_transaction(session_id, local_agent, Some(worker_ref))
            .await
    }

    pub(crate) async fn move_agent_to_local(
        &self,
        session_id: &str,
        agent_ref: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let remote_agent =
            self.owned
                .ensure_agent_ref_owner(agent_ref, caller_user_id, "move agent to local")?;
        self.move_agent_transaction(session_id, remote_agent, None)
            .await
    }

    pub(crate) async fn destroy_agent_in_session(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.into(),
                agent_id: agent_id.into(),
            });
        }
        self.destroy_agent(agent_id, caller_user_id).await
    }

    /// Marks the agent's subtree as deleting, then destroys the agent and its
    /// sub-agents depth-first (A4).
    pub(crate) async fn destroy_agent(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.mark_subtree_deleting(agent_id, caller_user_id)?;
        self.destroy_subtree(agent_id, caller_user_id).await
    }

    /// `cascade` destroys a sub-agent whose parent the command already removed:
    /// the command's own target is gone, so only its epoch, peer and grant are
    /// rechecked, not its reach.
    pub(super) async fn destroy_one_agent(
        &self,
        agent_id: &str,
        caller_user_id: &str,
        cascade: bool,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_destroy(cascade)?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let local_provider_run_ids = if agent.remote_execution().is_none() {
            self.owned
                .provider_store
                .list_runs()
                .into_iter()
                .filter(|run| run.agent_instance_id() == Some(agent_id))
                .map(|run| run.id().to_string())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        // Slice membership is the durable attachment authority. A worker kernel id can
        // legitimately be stale after a slice or home-kernel restart, so inferring the
        // attachment from remote execution would leave a deleted agent pinned to its
        // slice forever.
        let slice_refs = self
            .owned
            .slice_store
            .list()
            .into_iter()
            .filter(|slice| slice.agent_ids.iter().any(|value| value == agent_id))
            .map(|slice| slice.id)
            .collect::<Vec<_>>();
        self.owned
            .ensure_agent_owner(agent.id(), caller_user_id, "destroy agent")?;
        self.authorize_destroy(cascade)?;
        // Local deletion retains its app-lock-independent owned-state path.
        let destroyed = if agent.remote_execution().is_some() {
            self.destroy_agent_on_worker(&agent, caller_user_id, cascade)
                .await?
        } else {
            self.owned.destroy_agent(agent_id, caller_user_id)?
        };
        let mut detached_slices = Vec::new();
        for slice_ref in slice_refs {
            let slice = self.owned.slice_store.detach_agent(
                &slice_ref,
                destroyed.id(),
                crate::session::unix_epoch_ms(),
            )?;
            self.owned.durable_state_store.append_event(
                "slice.updated",
                Some(slice.id.clone()),
                serde_json::json!({ "slice": &slice }),
            )?;
            detached_slices.push(slice);
        }
        self.owned.owner_view.detach(destroyed.id());
        self.remove_destroyed_agent_provider_processes(local_provider_run_ids);
        end_agent_processes(destroyed.session_id(), agent_id).await?;
        crate::agent_temp::clear_agent(destroyed.session_id(), agent_id);
        if destroyed.answers_visitor() {
            crate::provider::visitor_place::VisitorPlace::of(destroyed.session_id(), agent_id)
                .remove();
        }
        self.append_agent_durable_event("agent.deleted", &destroyed, None)
            .await?;
        for slice in detached_slices {
            self.cleanup_unused_agent_slice(&slice).await;
        }
        // The workflows it answered for are the person's again.
        self.fall_back_for_deleted_agent(&destroyed).await;
        // Its blocked tasks no longer need the owner: their Resume/Cancel cards go with it.
        self.retract_stale_task_owner_interactions(destroyed.session_id())
            .await;
        // MP-08 / MP-09 / MP-10 / MP-11 A12-S02: a removed delegate is a
        // terminal source now; wake its waiting parent through the shared
        // reconciliation path rather than the next 30-second periodic sweep.
        self.schedule_agent_lifecycle_sweep();
        Ok(destroyed)
    }

    /// The worker ends the agent first. Relay projection ingestion also owns the app lock, so
    /// the home deletes under it: an already-admitted snapshot cannot revive the ended run. A
    /// prompt that met the ended lease meanwhile may have renewed it; then the new one ends too.
    async fn destroy_agent_on_worker(
        &self,
        agent: &crate::agent::AgentInstance,
        caller_user_id: &str,
        cascade: bool,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent_id = agent.id();
        let mut binding = agent.remote_execution().cloned();
        loop {
            if let Some(leased) = &binding {
                self.authorize_destroy(cascade)?;
                self.end_worker_execution(leased, &|| self.authorize_destroy(cascade))
                    .await
                    .map_err(|error| DaemonError::AgentWorkerCleanup {
                        agent_id: agent_id.to_owned(),
                        source: Box::new(error),
                    })?;
            }
            let step = self
                .with_app_side_effect(|app| {
                    let now = app
                        .agents()
                        .get_agent(agent_id)?
                        .remote_execution()
                        .cloned();
                    let lease = |binding: &Option<crate::agent::RemoteAgentBinding>| {
                        binding.as_ref().map(|b| b.execution_lease_id.clone())
                    };
                    if now.is_some() && lease(&now) != lease(&binding) {
                        return Ok(Err(now));
                    }
                    self.owned.destroy_agent(agent_id, caller_user_id).map(Ok)
                })
                .await?;
            match step {
                Ok(destroyed) => return Ok(destroyed),
                Err(renewed) => binding = renewed,
            }
        }
    }

    /// Ends the leased agent and its lease; the app lock is free while the worker answers.
    pub(super) async fn end_worker_execution(
        &self,
        binding: &crate::agent::RemoteAgentBinding,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<(), DaemonError> {
        let plan = self
            .with_app_side_effect(|app| app.prepare_remote_execution_cleanup(binding))
            .await;
        let result = Box::pin(plan.execute(authorize)).await;
        self.with_app_side_effect(|app| app.commit_remote_execution_cleanup(result))
            .await
    }

    fn authorize_destroy(&self, cascade: bool) -> Result<(), DaemonError> {
        if cascade {
            self.authorize_current_external_response()
        } else {
            self.authorize_current_external_command()
        }
    }

    fn agents_leased_to_workers(&self, session_id: &str) -> Vec<crate::agent::AgentInstance> {
        self.session_agents(session_id)
            .into_iter()
            .filter(|agent| agent.remote_execution().is_some())
            .collect()
    }

    /// A Room that is gone no longer needs the machines its agents ran on:
    /// destroying each lease ends the worker's backing Room and, with it, the
    /// terminals it hosts. A worker that cannot be reached keeps its lease
    /// until the lease expires; the failure is logged, never raised, because
    /// the Room is already gone.
    pub(super) async fn release_worker_leases(&self, agents: Vec<crate::agent::AgentInstance>) {
        for agent in agents {
            let Some(binding) = agent.remote_execution() else {
                continue;
            };
            let released = self
                .end_worker_execution(binding, &|| self.authorize_current_external_command())
                .await;
            if let Err(error) = released {
                crate::logging::error_with_fields(
                    "daemon.room_workers",
                    "failed to release a worker lease of an ended Room; its terminals stay until the lease expires",
                    serde_json::json!({
                        "agent_id": agent.id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    /// The owner must not wait for an unreachable worker: its lease is
    /// released in the background and a failure is only logged.
    pub(super) fn release_worker_leases_in_background(
        &self,
        agents: Vec<crate::agent::AgentInstance>,
    ) {
        let state = self.clone();
        tokio::spawn(async move { state.release_worker_leases(agents).await });
    }

    fn remove_destroyed_agent_provider_processes(&self, provider_run_ids: Vec<String>) {
        if provider_run_ids.is_empty() {
            return;
        }
        let immediate_provider_run_ids = provider_run_ids.clone();
        if let Some(results) = self.try_with_app_side_effect(move |app| {
            Self::remove_destroyed_agent_provider_processes_from_app(
                app,
                &immediate_provider_run_ids,
            )
        }) {
            self.finish_destroyed_agent_provider_process_removal(results);
            return;
        }

        let state = self.clone();
        tokio::spawn(async move {
            let results = state
                .with_app_side_effect(move |app| {
                    Self::remove_destroyed_agent_provider_processes_from_app(app, &provider_run_ids)
                })
                .await;
            state.finish_destroyed_agent_provider_process_removal(results);
        });
    }

    fn remove_destroyed_agent_provider_processes_from_app(
        app: &mut crate::app::DaemonApp,
        provider_run_ids: &[String],
    ) -> Vec<ProviderProcessRemovalResult> {
        provider_run_ids
            .iter()
            .map(|provider_run_id| {
                (
                    provider_run_id.clone(),
                    crate::app::ProviderLaunchProcessRuntime::new(app).remove_run(provider_run_id),
                )
            })
            .collect()
    }

    fn finish_destroyed_agent_provider_process_removal(
        &self,
        results: Vec<ProviderProcessRemovalResult>,
    ) {
        for (provider_run_id, result) in results {
            match result {
                Ok((_, process_key)) => self
                    .owned
                    .remove_provider_process_tracking_for_run(&provider_run_id, process_key),
                Err(error) if crate::pty::cleanup_retained_for_retry(&error) => {
                    let state = self.clone();
                    tokio::spawn(async move {
                        if let Ok((_, process_key)) = state
                            .finish_provider_process_retirement(&provider_run_id)
                            .await
                        {
                            state.owned.remove_provider_process_tracking_for_run(
                                &provider_run_id,
                                process_key,
                            );
                        }
                    });
                }
                Err(error) => crate::logging::error_with_fields(
                    "daemon.provider_process_gc",
                    "failed to remove provider process for destroyed agent",
                    serde_json::json!({
                        "provider_run_id": provider_run_id,
                        "error": error.to_string(),
                    }),
                ),
            }
        }
    }

    pub(crate) async fn end_session(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.end_session_for(session_id, "runtime_end_session")
            .await
    }

    /// The archive's end carries its own reason: the same durable write marks the Room for the project's restore.
    pub(super) async fn end_session_for_project_archive(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.end_session_for(session_id, crate::durable_state::PROJECT_ARCHIVE_END_REASON)
            .await
    }

    async fn end_session_for(
        &self,
        session_id: &str,
        reason: &'static str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let owned = &self.owned;
        let durable_session = owned.session_end_snapshot(session_id)?;
        self.owned.durable_state_store.outside_publish(
            session_id,
            None,
            crate::local::OutsideEventValue::Session {
                state: crate::local::EventSessionState::Ended,
            },
            "session ended",
            crate::local::EventRefs::default(),
        )?;
        self.append_session_durable_event("session.ended", &durable_session, reason)
            .await?;
        self.stop_managed_environment_for_session_lifecycle(session_id)
            .await;
        for agent in owned.agent_store.get_session_agents(session_id) {
            self.forget_agent_grants(agent.id());
        }
        let worker_agents = self.agents_leased_to_workers(session_id);
        let (session, terminated_run_ids) = owned.end_session(session_id)?;
        self.end_room_terminals(session_id);
        self.release_worker_leases(worker_agents).await;
        self.sweep_kernel_access();
        owned.clear_session_prompt_runtime_state(session_id);
        let session = owned.publish_session_after_durable_mutation(session);
        // Listener refresh errors must not bypass the source Room's process cleanup.
        let notification_availability = self.sync_agent_notification_trigger_availability();
        for provider_run_id in terminated_run_ids {
            let _ = self.retire_provider_run_process(&provider_run_id).await;
        }
        self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
        self.detach_session_slices(&session).await?;
        owned.terminal_stream.remove_session(session_id);
        owned.session_store.retire_ended_session(session_id);
        notification_availability?;
        Ok(session)
    }

    pub(crate) async fn delete_session_ref(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session_id = self
            .resolve_session_ref_id_for_delete(session_ref, workspace_id)
            .await?;
        self.delete_session_id(&session_id).await
    }

    /// Deletes a session by id, including a hidden one (a deployment copy's).
    pub(crate) async fn delete_session_id(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session_id = session_id.to_string();
        let owned = &self.owned;
        let session_before_delete = owned.session_store.get_session(&session_id)?;
        let durable_session = owned.session_end_snapshot(&session_id)?;
        let durable_project_delete = owned.project_removed_by_session_delete(&session_id)?;
        let _vault_observation_guard = self.vault_observation_mutation_guard().await;
        // Revoke the bound worker copy while its Room/slice binding still exists.
        if self
            .owned
            .room_secret_observations
            .protects_bytes(&session_id)
        {
            self.room_browser_controller_command(&session_id,
                crate::transport::room_browser_controller::RoomBrowserControllerCommand::ClearSecretObservation { disposition: Default::default() }).await?;
        }
        self.append_session_durable_event(
            "session.deleted",
            &durable_session,
            "runtime_delete_session",
        )
        .await?;
        if let Some(project) = durable_project_delete.as_ref() {
            self.append_project_durable_event("project.deleted", project)?;
        }
        self.stop_managed_environment_for_session_lifecycle(&session_id)
            .await;
        for agent in owned.agent_store.get_session_agents(&session_id) {
            self.forget_agent_grants(agent.id());
        }
        let worker_agents = self.agents_leased_to_workers(&session_id);
        let (session, terminated_run_ids, removed_project) =
            owned.delete_session(session_before_delete)?;
        // Swept only now: the Room is gone, so an open that raced the delete
        // fails its own Room check instead of outliving this sweep.
        self.end_room_terminals(&session_id);
        crate::provider::visitor_place::remove_room(&session_id);
        self.release_worker_leases(worker_agents).await;
        self.sweep_kernel_access();
        debug_assert_eq!(
            removed_project.as_ref().map(|project| project.id()),
            durable_project_delete.as_ref().map(|project| project.id()),
        );
        owned.clear_session_prompt_runtime_state(&session_id);
        owned.remove_session_projection_after_durable_mutation(&session_id);
        owned.terminal_stream.remove_session(&session_id);
        let notification_availability = self.sync_agent_notification_trigger_availability();
        // MP-08/MP-10/MP-11: after commit, upgrade retirement to a worker wipe.
        // A missed write is reconstructed from the orphaned slice on start/reconnect.
        if let Some(slice) = owned.slice_store.environment_slice(&session_id) {
            if owned.room_secret_observations.defer_revocation(
                &session_id, &slice, crate::transport::room_browser_controller::SecretObservationDisposition::DeleteRoom,
            ).is_err() {
                tracing::warn!("MP-08/MP-10/MP-11: deleted Room worker wipe remains pending");
            }
            self.retry_slice_observation_revocations(&slice.id);
        }
        for provider_run_id in terminated_run_ids {
            let _ = self.retire_provider_run_process(&provider_run_id).await;
        }
        if self.detach_session_slices(&session).await.is_err() {
            tracing::warn!(
                "MP-08/MP-10/MP-11: Room deleted; slice detachment cleanup remains incomplete"
            );
        }
        let protection = &self.owned.room_secret_observations;
        match protection.barrier(&session_id) {
            Ok(barrier) => {
                let _observation_guard = barrier.write_owned().await;
                if protection.delete_room(&session_id).is_err() {
                    tracing::warn!(
                        "MP-08/MP-10/MP-11: Room deleted; observation cleanup remains fenced"
                    );
                }
            }
            Err(_) => tracing::warn!(
                "MP-08/MP-10/MP-11: Room deleted; observation cleanup remains fenced"
            ),
        }
        notification_availability?;
        Ok(session)
    }

    async fn stop_managed_environment_for_session_lifecycle(&self, session_id: &str) {
        if !self.browser_controller_enabled_for_room(session_id) {
            return;
        }
        let result = match self.room_environment_snapshot(session_id) {
            Ok(_) => self
                .stop_managed_room_environment_runtime(session_id)
                .await
                .map(|_| ()),
            Err(crate::session::EnvironmentError::EnvironmentNotFound { .. }) => Ok(()),
            Err(error) => Err(DaemonError::LocalTransport {
                operation: "environment.stop.session_lifecycle",
                message: format!("{}: {error:?}", error.code()),
            }),
        };
        if let Err(error) = result {
            tracing::warn!(
                session_id,
                error = %error,
                "managed browser environment cleanup failed during session teardown"
            );
        }
    }

    async fn detach_session_slices(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> Result<(), DaemonError> {
        let session_id = session.id();
        let attached_slices = self.owned.slice_store.list_by_session(session_id);
        for slice in attached_slices {
            let mut detached = slice;
            for agent in session.agents() {
                detached = self.owned.slice_store.detach_agent(
                    &detached.id,
                    agent.id(),
                    crate::session::unix_epoch_ms(),
                )?;
            }
            let detached = self.owned.slice_store.detach_session(
                &detached.id,
                session_id,
                crate::session::unix_epoch_ms(),
            )?;
            self.owned.durable_state_store.append_event(
                "slice.updated",
                Some(detached.id.clone()),
                serde_json::json!({ "slice": &detached }),
            )?;
            self.cleanup_unused_agent_slice(&detached).await;
        }
        Ok(())
    }

    pub(crate) async fn delete_current_kernel_sessions(
        &self,
    ) -> Result<Vec<crate::session::RuntimeSession>, DaemonError> {
        let session_ids: Vec<String> = self
            .owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .map(|session| session.id().to_string())
            .collect();
        let mut deleted_sessions = Vec::with_capacity(session_ids.len());
        for session_id in session_ids {
            let session = self.delete_session_ref(&session_id, None).await?;
            deleted_sessions.push(session);
        }
        Ok(deleted_sessions)
    }
}

#[derive(Default)]
struct UnpublishedSessionPublicationProgress {
    project_created: bool,
}

struct UnpublishedSessionGuard {
    store: crate::session::SessionStateStore,
    session_id: String,
    spawned_agent: Option<(String, String)>,
    resolved: bool,
}

impl UnpublishedSessionGuard {
    fn new(store: &crate::session::SessionStateStore, session_id: &str) -> Self {
        Self {
            store: store.clone(),
            session_id: session_id.to_string(),
            spawned_agent: None,
            resolved: false,
        }
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn track_agent(&mut self, agent: &crate::agent::AgentInstance) {
        self.spawned_agent = Some((agent.id().to_string(), agent.owner_user_id().to_string()));
    }

    fn take_agent(&mut self) -> Option<(String, String)> {
        self.spawned_agent.take()
    }

    fn publish(&mut self) {
        self.resolve();
    }

    fn rollback_store(
        &mut self,
    ) -> Result<
        (
            crate::session::RuntimeSession,
            Option<crate::session::RuntimeProject>,
        ),
        DaemonError,
    > {
        let deleted = self
            .store
            .write()
            .delete_session_with_project_cleanup(&self.session_id)?;
        self.resolve();
        Ok(deleted)
    }

    fn resolve(&mut self) {
        self.resolved = true;
    }
}

impl Drop for UnpublishedSessionGuard {
    fn drop(&mut self) {
        if self.resolved {
            return;
        }
        if let Err(error) = self.rollback_store() {
            crate::logging::warn_with_fields(
                "daemon.kernel_session",
                "failed to roll back unpublished session",
                serde_json::json!({
                    "session_id": self.session_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

fn prepare_local_session_worktree_placement(
    mut request: crate::session::CreateSessionRequest,
) -> Result<crate::session::CreateSessionRequest, DaemonError> {
    crate::git_worktree_placement::preflight_existing_absolute_directory(
        &request.workspace_id,
        "workspace_id",
        "session.create",
    )?;
    crate::git_worktree_placement::preflight_existing_absolute_directory(
        &request.worktree_id,
        "worktree_id",
        "session.create",
    )?;
    let Some(placement) = request.worktree_placement.take() else {
        return Ok(request);
    };
    let resolved = crate::git_worktree_placement::prepare_git_worktree(
        &placement,
        std::path::Path::new(&request.worktree_id),
        None,
        "session.create",
    )?;
    request.worktree_id = resolved;
    Ok(request)
}

fn canonicalize_session_workspace(
    mut request: crate::session::CreateSessionRequest,
) -> crate::session::CreateSessionRequest {
    let Some(workspace_id) = crate::runtime::workspace_git_common::canonical_workspace_path(
        &request.workspace_id,
        &request.worktree_id,
    ) else {
        return request;
    };
    if workspace_id != request.workspace_id {
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "canonicalized session workspace from linked worktree",
            serde_json::json!({
                "requested_workspace_id": request.workspace_id,
                "worktree_id": request.worktree_id,
                "workspace_id": workspace_id,
            }),
        );
        request.workspace_id = workspace_id;
    }
    request
}

fn codex_linux_slice_live_sync_request(
    request: crate::session::CreateSessionRequest,
    slice: &crate::slice::SliceRecord,
) -> Result<crate::session::CreateSessionRequest, DaemonError> {
    if !is_codex_linux_local_docker_slice_session(&request, slice) {
        return Ok(request);
    }
    if request.workspace_live_sync_mode == Some(crate::config::WorkspaceLiveSyncMode::Managed) {
        return Err(DaemonError::LocalTransport {
            operation: "session.create",
            message: "Codex Linux slice sessions do not support managed workspace live sync yet; use tracked live sync for this slice".to_string(),
        });
    }
    Ok(request)
}

fn is_codex_linux_local_docker_slice_session(
    request: &crate::session::CreateSessionRequest,
    slice: &crate::slice::SliceRecord,
) -> bool {
    slice.backend == crate::slice::SliceBackendKind::LocalDocker
        && slice.os.eq_ignore_ascii_case("linux")
        && request
            .agent_defaults
            .as_ref()
            .map(|defaults| defaults.provider.as_str())
            .is_some_and(|provider| provider == "codex")
}

fn session_request_provider(request: &crate::session::CreateSessionRequest) -> Option<&str> {
    request
        .agent_defaults
        .as_ref()
        .map(|defaults| defaults.provider.as_str())
        .filter(|provider| !provider.trim().is_empty() && *provider != "default")
}

pub(super) fn kernel_ref_matches_local_config(
    config: &crate::config::DaemonConfig,
    kernel_ref: &str,
) -> bool {
    let kernel_ref = kernel_ref.trim();
    !kernel_ref.is_empty() && config.daemon_id == kernel_ref
}

fn slice_worker_ready(slice: &crate::slice::SliceRecord, provider: Option<&str>) -> bool {
    if slice.worker_kernel_id.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    let Some(provider) = provider else {
        return true;
    };
    slice
        .providers
        .iter()
        .any(|candidate| candidate == provider)
}

/// A deleted agent's jobs end, including those of a provider process removed later.
pub(super) async fn end_agent_processes(
    session_id: &str,
    agent_id: &str,
) -> Result<(), DaemonError> {
    let (session_id, owner) = (
        session_id.to_string(),
        crate::runtime::process_resources::SessionProcessOwner::Agent(agent_id.to_string()),
    );
    tokio::task::spawn_blocking(move || {
        crate::runtime::process_resources::end_owner(Some(&session_id), Some(&owner))
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "end agent processes",
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn runtime_state_for_rollback_test() -> KernelRuntimeState {
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon should boot"),
        ));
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
            let app = app.lock().await;
            (
                app.config_projection_store(),
                app.session_state_store(),
                app.agents().clone(),
                app.attachments().clone(),
                app.providers().clone(),
                app.provider_process_tracking_store(),
                app.slices(),
                app.session_state_projection_store(),
                app.provider_run_projection_store(),
                app.operational_history_store(),
                app.durable_state_store(),
                app.prompt_state_owner(),
                app.active_turn_store(),
                app.prompt_activity_store(),
                app.prompt_workspace_claim_store(),
                app.structured_output_record_store(),
                app.terminal_stream_store(),
                app.workflow_design_event_store(),
                app.metaagent_event_store(),
                app.workspace_coordinator(),
            )
        };
        KernelRuntimeState::new_with_owned_state(
            app,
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

    fn create_activity_test_session(
        runtime: &KernelRuntimeState,
        label: &str,
    ) -> crate::session::RuntimeSession {
        SessionStateOwner::new(runtime.owned.session_store.clone())
            .create_session(crate::session::CreateSessionRequest::new(
                format!("workspace-{label}"),
                format!("worktree-{label}"),
            ))
            .expect("activity test session should create")
    }

    fn install_durable_event_failure(
        runtime: &KernelRuntimeState,
        trigger_name: &str,
        event_kind: &str,
    ) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
            .expect("durable database should open for failure injection");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER {trigger_name}
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = '{event_kind}'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected durable mutation failure');
                 END;"
            ))
            .expect("durable mutation failure trigger should install");
        connection
    }

    #[tokio::test]
    async fn workflow_persistence_failure_does_not_publish_projection_or_activity() {
        let runtime = runtime_state_for_rollback_test().await;
        runtime
            .ensure_managed_activity_tracking("kernel-workflow-order")
            .expect("managed activity tracking should activate before work");
        let mut session = create_activity_test_session(&runtime, "workflow-order");
        let session_id = session.id().to_string();
        let mut workflow_run = crate::session::WorkflowRun::new(
            "run-order",
            "workflow-order",
            "endpoint-order",
            "node-order",
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        workflow_run.set_status(crate::session::WorkflowRunStatus::Running);
        session.create_workflow_run(workflow_run);
        runtime.owned.session_store.restore_session(session);
        runtime.record_managed_activity_transition_for_test();
        let projected = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("busy workflow projection should publish");
        assert_eq!(
            projected
                .workflow_run("run-order")
                .expect("workflow run should project")
                .status(),
            crate::session::WorkflowRunStatus::Running
        );
        let runtime_sequence = runtime.managed_activity_change_sequence();
        let projection_sequence = runtime.owned.session_projection.change_sequence();

        let mut completed = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("workflow session should exist");
        completed
            .workflow_run_mut("run-order")
            .expect("workflow run should exist")
            .set_status(crate::session::WorkflowRunStatus::Completed);
        runtime.owned.session_store.restore_session(completed);
        let connection = install_durable_event_failure(
            &runtime,
            "fail_workflow_runtime_update_order",
            "workflow.runtime.updated",
        );

        let error = runtime
            .owned
            .persist_workflow_runtime_session(&session_id, "workflow_order_test")
            .expect_err("workflow durable transition should fail");

        connection
            .execute_batch("DROP TRIGGER fail_workflow_runtime_update_order;")
            .expect("workflow failure trigger should be removed");
        assert!(error
            .to_string()
            .contains("injected durable mutation failure"));
        assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
        assert_eq!(
            runtime.owned.session_projection.change_sequence(),
            projection_sequence
        );
        assert_eq!(
            runtime
                .owned
                .session_projection
                .get(&session_id)
                .expect("last durable projection should remain")
                .workflow_run("run-order")
                .expect("projected workflow should remain")
                .status(),
            crate::session::WorkflowRunStatus::Running
        );
        assert!(runtime.managed_activity_report_snapshot().is_err());
    }

    #[tokio::test]
    async fn metaagent_persistence_failure_does_not_publish_projection_or_activity() {
        let runtime = runtime_state_for_rollback_test().await;
        runtime
            .ensure_managed_activity_tracking("kernel-metaagent-order")
            .expect("managed activity tracking should activate before work");
        let session = create_activity_test_session(&runtime, "metaagent-order");
        let session_id = session.id().to_string();
        runtime
            .owned
            .session_snapshot(&session_id)
            .expect("idle session projection should publish");
        let runtime_sequence = runtime.managed_activity_change_sequence();
        let projection_sequence = runtime.owned.session_projection.change_sequence();
        runtime
            .owned
            .session_store
            .write()
            .enqueue_metaagent_task(
                &session_id,
                "metaagent-order",
                "attachment-order",
                "perform ordered work",
                Vec::new(),
            )
            .expect("metaagent task should enqueue");
        let connection = install_durable_event_failure(
            &runtime,
            "fail_metaagent_session_update_order",
            "session.updated",
        );

        let error = runtime
            .persist_metaagent_task_session_update(&session_id, "metaagent_order_test")
            .expect_err("metaagent durable transition should fail");

        connection
            .execute_batch("DROP TRIGGER fail_metaagent_session_update_order;")
            .expect("metaagent failure trigger should be removed");
        assert!(error
            .to_string()
            .contains("injected durable mutation failure"));
        assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
        assert_eq!(
            runtime.owned.session_projection.change_sequence(),
            projection_sequence
        );
        assert!(runtime
            .owned
            .session_projection
            .get(&session_id)
            .expect("last durable projection should remain")
            .queued_metaagent_tasks()
            .is_empty());
        assert!(runtime.managed_activity_report_snapshot().is_err());
    }

    #[tokio::test]
    async fn ending_session_with_active_turn_survives_restart() {
        let runtime = runtime_state_for_rollback_test().await;
        let config = runtime.app.lock().await.config().clone();
        let worktree = crate::test_support::TestWorktree::new("active-turn-restart");
        let LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } = runtime
            .create_session_response(worktree.session_request())
            .await
            .unwrap()
        else {
            panic!("expected session")
        };
        let session_id = session.id().to_owned();
        let agent_id = agent.id().to_owned();
        let run = runtime
            .with_app_side_effect(|app| {
                app.launch_provider(
                    crate::provider::LaunchProviderRequest::new(
                        &session_id,
                        "dev-stub",
                        "default",
                        "default",
                        "model",
                    )
                    .with_agent_id(&agent_id),
                )
            })
            .await
            .unwrap();
        runtime
            .owned
            .active_turns
            .start(crate::app::ActiveTurnState::new(
                session_id.clone(),
                agent_id,
                "active-prompt".into(),
                run.id().into(),
            ));
        runtime.end_session(&session_id).await.unwrap();
        let ended_sequence = runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.ended")
            .unwrap()[0]
            .sequence;
        assert!(runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.activity.updated")
            .unwrap()
            .iter()
            .all(|event| event.sequence < ended_sequence));
        // Replays from older executables may already contain a late completion.
        runtime
            .owned
            .durable_state_store
            .append_event(
                "session.activity.updated",
                Some(session_id.clone()),
                serde_json::json!({"last_activity_at_ms": crate::session::unix_epoch_ms() + 100}),
            )
            .unwrap();
        drop(runtime);
        let restored = DaemonApp::bootstrap(config).unwrap();
        assert_eq!(
            restored
                .sessions()
                .get_session(&session_id)
                .unwrap()
                .status(),
            crate::session::SessionStatus::Ended
        );
    }

    #[tokio::test]
    async fn ending_last_active_session_persists_final_idle_transition() {
        let runtime = runtime_state_for_rollback_test().await;
        runtime
            .ensure_managed_activity_tracking("kernel-end-session-order")
            .expect("managed activity tracking should activate before work");
        let session = create_activity_test_session(&runtime, "end-session-order");
        let session_id = session.id().to_string();
        runtime
            .owned
            .session_store
            .write()
            .enqueue_metaagent_task(
                &session_id,
                "metaagent-end",
                "attachment-end",
                "finish before shutdown",
                Vec::new(),
            )
            .expect("session work should enqueue");
        runtime.record_managed_activity_transition_for_test();
        let (_, busy) = runtime
            .managed_activity_report_snapshot()
            .expect("busy activity should be durable");
        assert_eq!(busy.working_agent_count, 1);
        runtime
            .owned
            .session_snapshot(&session_id)
            .expect("busy session projection should publish");
        let projection_sequence = runtime.owned.session_projection.change_sequence();

        let ended = runtime
            .end_session(&session_id)
            .await
            .expect("last active session should end durably");

        assert_eq!(ended.status(), crate::session::SessionStatus::Ended);
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .load_events_by_kind("session.ended")
                .expect("session end events should read")
                .len(),
            1
        );
        let (_, idle) = runtime
            .managed_activity_report_snapshot()
            .expect("final idle activity should be durable");
        assert_eq!(idle.working_agent_count, 0);
        assert!(idle.changed_at_ms >= busy.changed_at_ms);
        assert!(runtime.owned.session_projection.change_sequence() > projection_sequence);
        // An ended session is retired from the live projection; its end is durable above.
        assert!(
            runtime.owned.session_projection.get(&session_id).is_none(),
            "an ended session leaves the live projection"
        );
    }

    #[tokio::test]
    async fn session_end_persistence_failure_preserves_snapshot_activity_and_retry() {
        let runtime = runtime_state_for_rollback_test().await;
        runtime
            .ensure_managed_activity_tracking("kernel-end-session-failure")
            .expect("managed activity tracking should activate before work");
        let session = create_activity_test_session(&runtime, "end-session-failure");
        let session_id = session.id().to_string();
        runtime
            .owned
            .session_store
            .write()
            .enqueue_metaagent_task(
                &session_id,
                "metaagent-end-failure",
                "attachment-end-failure",
                "remain busy until durable end",
                Vec::new(),
            )
            .expect("session work should enqueue");
        runtime.record_managed_activity_transition_for_test();
        let (_, busy) = runtime
            .managed_activity_report_snapshot()
            .expect("busy activity should be durable");
        assert_eq!(busy.working_agent_count, 1);
        runtime
            .owned
            .session_snapshot(&session_id)
            .expect("busy session projection should publish");
        let runtime_sequence = runtime.managed_activity_change_sequence();
        let projection_sequence = runtime.owned.session_projection.change_sequence();
        let projected_status = runtime
            .owned
            .session_projection
            .get(&session_id)
            .expect("busy session should project")
            .status();
        let connection =
            install_durable_event_failure(&runtime, "fail_session_end_order", "session.ended");

        let error = runtime
            .end_session(&session_id)
            .await
            .expect_err("session end durable transition should fail");

        connection
            .execute_batch("DROP TRIGGER fail_session_end_order;")
            .expect("session end failure trigger should be removed");
        assert!(error
            .to_string()
            .contains("injected durable mutation failure"));
        assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
        assert_eq!(
            runtime.owned.session_projection.change_sequence(),
            projection_sequence
        );
        assert_eq!(
            runtime
                .owned
                .session_projection
                .get(&session_id)
                .expect("last durable projection should remain")
                .status(),
            projected_status
        );
        let fresh = runtime
            .session_snapshot(&session_id)
            .await
            .expect("failed durable end must leave the session readable");
        assert_eq!(fresh.status(), projected_status);
        assert!(fresh.has_pending_session_task());
        runtime.record_managed_activity_transition_for_test();
        let (_, still_busy) = runtime
            .managed_activity_report_snapshot()
            .expect("an unrelated activity hook must retain the durable busy state");
        assert_eq!(still_busy.working_agent_count, 1);
        assert!(runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.ended")
            .expect("session end events should read")
            .is_empty());

        let ended = runtime
            .end_session(&session_id)
            .await
            .expect("session end should remain retryable");
        assert_eq!(ended.status(), crate::session::SessionStatus::Ended);
        let (_, idle) = runtime
            .managed_activity_report_snapshot()
            .expect("successful retry should persist idle activity");
        assert_eq!(idle.working_agent_count, 0);
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .load_events_by_kind("session.ended")
                .expect("session end events should read")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn session_delete_persistence_failure_preserves_retry_and_final_idle_transition() {
        let runtime = runtime_state_for_rollback_test().await;
        runtime
            .ensure_managed_activity_tracking("kernel-delete-session-failure")
            .expect("managed activity tracking should activate before work");
        let session = create_activity_test_session(&runtime, "delete-session-failure");
        let session_id = session.id().to_string();
        runtime
            .owned
            .session_store
            .write()
            .enqueue_metaagent_task(
                &session_id,
                "metaagent-delete-failure",
                "attachment-delete-failure",
                "remain busy until durable delete",
                Vec::new(),
            )
            .expect("session work should enqueue");
        runtime.record_managed_activity_transition_for_test();
        let (_, busy) = runtime
            .managed_activity_report_snapshot()
            .expect("busy activity should be durable");
        assert_eq!(busy.working_agent_count, 1);
        runtime
            .owned
            .session_snapshot(&session_id)
            .expect("busy session projection should publish");
        let runtime_sequence = runtime.managed_activity_change_sequence();
        let projection_sequence = runtime.owned.session_projection.change_sequence();
        let connection =
            install_durable_event_failure(&runtime, "fail_session_delete_order", "session.deleted");

        let error = runtime
            .delete_session_ref(&session_id, None)
            .await
            .expect_err("session delete durable transition should fail");

        connection
            .execute_batch("DROP TRIGGER fail_session_delete_order;")
            .expect("session delete failure trigger should be removed");
        assert!(error
            .to_string()
            .contains("injected durable mutation failure"));
        assert_eq!(runtime.managed_activity_change_sequence(), runtime_sequence);
        assert_eq!(
            runtime.owned.session_projection.change_sequence(),
            projection_sequence
        );
        let fresh = runtime
            .session_snapshot(&session_id)
            .await
            .expect("failed durable delete must leave the session readable");
        assert!(fresh.has_pending_session_task());
        runtime.record_managed_activity_transition_for_test();
        let (_, still_busy) = runtime
            .managed_activity_report_snapshot()
            .expect("an unrelated activity hook must retain the durable busy state");
        assert_eq!(still_busy.working_agent_count, 1);
        assert!(runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.deleted")
            .expect("session delete events should read")
            .is_empty());

        let deleted = runtime
            .delete_session_ref(&session_id, None)
            .await
            .expect("session delete should remain retryable");
        assert_eq!(deleted.id(), session_id);
        assert!(runtime
            .owned
            .session_store
            .get_session(&session_id)
            .is_err());
        assert!(runtime.owned.session_projection.get(&session_id).is_none());
        let (_, idle) = runtime
            .managed_activity_report_snapshot()
            .expect("deleting the final busy session should persist idle activity");
        assert_eq!(idle.working_agent_count, 0);
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .load_events_by_kind("session.deleted")
                .expect("session delete events should read")
                .len(),
            1
        );
    }

    #[test]
    fn local_session_worktree_placement_creates_git_worktree_before_storing_session() {
        let repo = temp_git_repo("session-placement");
        let target = repo.with_file_name(format!(
            "{}-feature",
            repo.file_name().and_then(|name| name.to_str()).unwrap()
        ));
        let request = crate::session::CreateSessionRequest::new(
            repo.display().to_string(),
            repo.display().to_string(),
        )
        .with_worktree_placement(crate::agent::GitWorktreePlacement {
            target_directory: Some(target.display().to_string()),
            branch: Some("feature/session-placement".to_string()),
            from_ref: Some("HEAD".to_string()),
        });

        let adjusted = prepare_local_session_worktree_placement(request)
            .expect("session placement should create git worktree");

        assert_eq!(adjusted.worktree_id, target.display().to_string());
        assert!(target.is_dir());
        assert_eq!(
            git_output(&target, &["branch", "--show-current"]),
            "feature/session-placement"
        );
        let _ = std::fs::remove_dir_all(&target);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn linked_worktree_workspace_is_canonicalized_to_the_main_repository() {
        let repo = temp_git_repo("session-workspace-canonicalization");
        let worktree = repo.with_file_name(format!(
            "{}-linked",
            repo.file_name().and_then(|name| name.to_str()).unwrap()
        ));
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feature/session-workspace-canonicalization",
                worktree.to_str().unwrap(),
            ],
        );
        let request = crate::session::CreateSessionRequest::new(
            worktree.display().to_string(),
            worktree.display().to_string(),
        );

        let adjusted = canonicalize_session_workspace(request);

        assert_eq!(
            adjusted.workspace_id,
            std::fs::canonicalize(&repo).unwrap().display().to_string()
        );
        assert_eq!(adjusted.worktree_id, worktree.display().to_string());
        let _ = std::fs::remove_dir_all(&worktree);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn with_agent_defaults_cases() {
        {
            eprintln!("case: codex_linux_slice_sessions_keep_live_sync_off_by_default");
            let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex"))
                .with_slice_ref("linux-slice");

            let adjusted = codex_linux_slice_live_sync_request(request, &slice("linux"))
                .expect("codex linux slice should be adjusted");

            assert_eq!(adjusted.workspace_live_sync_mode, None);
        }
        {
            eprintln!("case: codex_linux_slice_sessions_reject_explicit_managed_live_sync");
            let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex"))
                .with_slice_ref("linux-slice")
                .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Managed);

            let error = codex_linux_slice_live_sync_request(request, &slice("linux"))
                .expect_err("managed codex linux slice should be rejected");

            assert!(error
                .to_string()
                .contains("do not support managed workspace live sync"));
        }
        {
            eprintln!("case: codex_linux_slice_sessions_keep_explicit_tracked_live_sync");
            let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex"))
                .with_slice_ref("linux-slice")
                .with_workspace_live_sync_mode(crate::config::WorkspaceLiveSyncMode::Tracked);

            let adjusted = codex_linux_slice_live_sync_request(request, &slice("linux"))
                .expect("codex linux slice should accept tracked mode");

            assert_eq!(
                adjusted.workspace_live_sync_mode,
                Some(crate::config::WorkspaceLiveSyncMode::Tracked)
            );
        }
        {
            eprintln!("case: non_codex_linux_slice_sessions_keep_requested_live_sync");
            let request = crate::session::CreateSessionRequest::new("workspace", "worktree")
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("opencode"))
                .with_slice_ref("linux-slice");

            let adjusted = codex_linux_slice_live_sync_request(request, &slice("linux"))
                .expect("non-codex slice should not be adjusted");

            assert_eq!(adjusted.workspace_live_sync_mode, None);
        }
    }

    #[test]
    fn slice_worker_readiness_requires_worker_presence_and_requested_provider() {
        let mut ready = slice("linux");
        assert!(slice_worker_ready(&ready, Some("codex")));
        assert!(slice_worker_ready(&ready, None));

        ready.worker_kernel_id = None;
        assert!(!slice_worker_ready(&ready, Some("codex")));

        ready.worker_kernel_id = Some("kernel-worker".to_string());
        assert!(!slice_worker_ready(&ready, Some("opencode")));
    }

    #[test]
    fn unpublished_remote_session_guard_rolls_back_later_initialization_errors() {
        let config = crate::config::DaemonConfig::for_tests();
        let store =
            crate::session::SessionStateStore::new(crate::session::SessionService::new(&config));
        let session = SessionStateOwner::new(store.clone())
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should create");
        let session_id = session.id().to_string();
        let project_id = session.project_id().to_string();

        let result = {
            let _guard = UnpublishedSessionGuard::new(&store, &session_id);
            Err::<(), DaemonError>(DaemonError::LocalTransport {
                operation: "session.create",
                message: "post-spawn initialization failed".to_string(),
            })
        };

        assert!(result.is_err());
        assert!(store.read().get_session(&session_id).is_err());
        assert!(store.read().get_project(&project_id).is_err());
    }

    #[test]
    fn unpublished_remote_session_guard_disarms_only_after_publication() {
        let config = crate::config::DaemonConfig::for_tests();
        let store =
            crate::session::SessionStateStore::new(crate::session::SessionService::new(&config));
        let session = SessionStateOwner::new(store.clone())
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should create");
        let session_id = session.id().to_string();
        let project_id = session.project_id().to_string();

        let mut guard = UnpublishedSessionGuard::new(&store, &session_id);
        guard.publish();
        drop(guard);

        assert!(store.read().get_session(&session_id).is_ok());
        assert!(store.read().get_project(&project_id).is_ok());
    }

    #[tokio::test]
    async fn unpublished_session_rollback_destroys_spawned_agent_without_delete_event() {
        let runtime = runtime_state_for_rollback_test().await;
        let session = SessionStateOwner::new(runtime.owned.session_store.clone())
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should create");
        let session_id = session.id().to_string();
        let project_id = session.project_id().to_string();
        let agent = runtime
            .owned
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "codex")
                    .with_owner_user_id(session.owner_user_id().to_string()),
            )
            .expect("agent should spawn");
        let agent_id = agent.id().to_string();
        let mut guard = UnpublishedSessionGuard::new(&runtime.owned.session_store, &session_id);
        guard.track_agent(&agent);

        runtime
            .rollback_unpublished_session(
                &mut guard,
                UnpublishedSessionPublicationProgress::default(),
            )
            .await;

        assert!(runtime.owned.agent_store.get_agent(&agent_id).is_err());
        assert!(runtime
            .owned
            .session_store
            .get_session(&session_id)
            .is_err());
        assert!(runtime
            .owned
            .session_store
            .get_project(&project_id)
            .is_err());
        assert!(runtime
            .owned
            .durable_state_store
            .load_events_after(0)
            .expect("durable events should read")
            .iter()
            .all(|event| event.kind != "session.deleted" && event.kind != "project.deleted"));
    }

    #[tokio::test]
    async fn session_publication_failure_compensates_published_project_only() {
        let runtime = runtime_state_for_rollback_test().await;
        let mut session = SessionStateOwner::new(runtime.owned.session_store.clone())
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session should create");
        let session_id = session.id().to_string();
        let project_id = session.project_id().to_string();
        let agent = runtime
            .owned
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "codex")
                    .with_owner_user_id(session.owner_user_id().to_string()),
            )
            .expect("agent should spawn");
        let agent_id = agent.id().to_string();
        runtime
            .owned
            .session_store
            .write()
            .set_focused_agent(&session_id, Some(agent_id.clone()))
            .expect("focused agent should update");
        session = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("session snapshot should refresh");
        let response = LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            event_subscription_error: None,
        };
        let mut guard = UnpublishedSessionGuard::new(&runtime.owned.session_store, &session_id);
        let LocalDaemonResponse::SessionCreated {
            agent: Some(agent), ..
        } = &response
        else {
            unreachable!("test response is session.created");
        };
        guard.track_agent(agent);
        let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
            .expect("durable database should open for failure injection");
        // Bind this regression to the real durable-event schema and writer path. A schema change
        // fails trigger installation, while a trigger that stops matching fails expect_err below.
        connection
            .execute_batch(
                "CREATE TRIGGER fail_unpublished_session_create
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.created'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected session.created failure');
                 END;",
            )
            .expect("session creation failure trigger should install");
        let mut unpublished_session = Some(guard);

        let error = runtime
            .publish_created_session_response(
                &response,
                None,
                &std::collections::BTreeSet::new(),
                unpublished_session.as_mut(),
            )
            .await
            .expect_err("durable session publication should fail");

        connection
            .execute_batch("DROP TRIGGER fail_unpublished_session_create;")
            .expect("session creation failure trigger should be removed");
        assert!(error
            .to_string()
            .contains("injected session.created failure"));
        assert!(runtime.owned.agent_store.get_agent(&agent_id).is_err());
        assert!(runtime
            .owned
            .session_store
            .get_session(&session_id)
            .is_err());
        assert!(runtime
            .owned
            .session_store
            .get_project(&project_id)
            .is_err());
        let project_creations = runtime
            .owned
            .durable_state_store
            .load_events_by_kind("project.created")
            .expect("project creation events should read");
        assert_eq!(project_creations.len(), 1);
        assert_eq!(
            project_creations[0].subject_id.as_deref(),
            Some(&*project_id)
        );

        let project_deletions = runtime
            .owned
            .durable_state_store
            .load_events_by_kind("project.deleted")
            .expect("project deletion events should read");
        assert_eq!(project_deletions.len(), 1);
        assert_eq!(
            project_deletions[0].subject_id.as_deref(),
            Some(&*project_id)
        );
        assert!(runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.created")
            .expect("session creation events should read")
            .is_empty());
        assert!(runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.deleted")
            .expect("session deletion events should read")
            .is_empty());
    }

    fn slice(os: &str) -> crate::slice::SliceRecord {
        crate::slice::SliceRecord {
            source_slice_ref: None,
            id: "slice-1".to_string(),
            name: "linux-slice".to_string(),
            owner_kernel_id: "kernel-home".to_string(),
            owner_machine_id: "machine-home".to_string(),
            environment_session_id: None,
            session_id: None,
            session_ids: Vec::new(),
            agent_ids: Vec::new(),
            delete_when_unused: false,
            backend: crate::slice::SliceBackendKind::LocalDocker,
            os: os.to_string(),
            display_mode: crate::slice::SliceDisplayMode::Headed,
            status: crate::slice::SliceStatus::Running,
            last_operation: None,
            last_operation_status: None,
            last_error: None,
            last_operation_at_ms: None,
            workspace_id: Some("workspace".to_string()),
            worktree_id: Some("worktree".to_string()),
            workspace_mount: None,
            development: None,
            development_storage_root: None,
            development_publication: None,
            worker_kernel_ref: "slice:linux-slice".to_string(),
            worker_kernel_id: Some("kernel-worker".to_string()),
            worker_machine_id: Some("machine-worker".to_string()),
            relay_endpoint: None,
            local_docker_ports: None,
            providers: vec!["codex".to_string()],
            provider_auth: Vec::new(),
            saved_state_ref: None,
            saved_state_status: None,
            saved_state_updated_at_ms: None,
            display_endpoint: None,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    fn temp_git_repo(label: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "chariox-{label}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("temp repo should be created");
        run_git(&root, &["init"]);
        run_git(&root, &["config", "user.email", "tests@example.invalid"]);
        run_git(&root, &["config", "user.name", "Chariox Tests"]);
        std::fs::write(root.join("README.md"), "worktree placement\n")
            .expect("fixture file should be written");
        run_git(&root, &["add", "README.md"]);
        run_git(&root, &["commit", "-m", "initial"]);
        root
    }

    fn git_output(cwd: &std::path::Path, args: &[&str]) -> String {
        let output = crate::process_spawn::command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git command should run");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn run_git(cwd: &std::path::Path, args: &[&str]) {
        let output = crate::process_spawn::command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git command should run");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[tokio::test]
    async fn session_activity_moves_for_prompt_transitions_but_not_presence_or_focus() {
        let runtime = runtime_state_for_rollback_test().await;
        let session = create_activity_test_session(&runtime, "semantic-activity");
        let id = session.id().to_owned();
        let before = session.last_activity_at_ms();
        let mut touched = session.clone();
        touched.touch();
        touched.set_focused_agent(Some("agent".into()));
        runtime.owned.session_store.restore_session(touched);
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&id)
                .unwrap()
                .last_activity_at_ms(),
            before
        );
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let prompt = crate::session::PromptQueueItem::new(
            "prompt",
            "attachment",
            "agent",
            "Work",
            crate::session::PromptStatus::Running,
        );
        // The Room's turn as each mirror stores it.
        let store = |active: Option<crate::session::PromptQueueItem>| {
            let writes = runtime.owned.prompt_state_owner.lock_prompt_state_writes();
            runtime
                .owned
                .commit_prompt_state_copy(&writes, &id, "agent", active, Default::default())
                .unwrap();
        };
        store(Some(prompt.clone()));
        let started = runtime
            .owned
            .session_store
            .get_session(&id)
            .unwrap()
            .last_activity_at_ms();
        assert!(started > before);
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        store(Some(prompt));
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&id)
                .unwrap()
                .last_activity_at_ms(),
            started
        );
        store(None);
        let ended = runtime
            .owned
            .session_store
            .get_session(&id)
            .unwrap()
            .last_activity_at_ms();
        assert!(ended > started);
        // A metadata snapshot captured before the turn cannot roll activity backwards.
        runtime.owned.session_store.restore_session(session);
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&id)
                .unwrap()
                .last_activity_at_ms(),
            ended
        );
    }

    #[tokio::test]
    async fn row1900_a_restart_keeps_a_rooms_members_and_its_revoked_invitations() {
        let config = crate::config::DaemonConfig::for_tests();
        let runtime_of = |app| {
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                16,
            )
            .runtime_state()
        };
        let runtime = runtime_of(crate::DaemonApp::bootstrap(config.clone()).unwrap());
        let worktree = crate::test_support::TestWorktree::new("row1900-members");
        let LocalDaemonResponse::SessionCreated { session, .. } = runtime
            .create_session_response(worktree.session_request())
            .await
            .unwrap()
        else {
            panic!("expected SessionCreated");
        };
        let (room, owner) = (session.id(), session.owner_user_id());
        let invite = |id: &str| {
            let level = crate::session::CollaborationLevel::Private;
            runtime.create_session_invite(room, id.into(), owner.into(), None, Some(2), level)
        };
        for id in ["used", "revoked"] {
            invite(id).unwrap();
        }
        runtime
            .join_session_invite(room, "used", "guest".into(), 1)
            .unwrap();
        runtime.revoke_session_invite(room, "revoked").unwrap();

        // What cannot be stored does not happen.
        let connection =
            install_durable_event_failure(&runtime, "fail_member_update", "session.updated");
        assert!(runtime
            .join_session_invite(room, "used", "late".into(), 1)
            .is_err());
        assert!(invite("unsaved").is_err());
        connection
            .execute_batch("DROP TRIGGER fail_member_update;")
            .unwrap();
        assert!(!runtime
            .session_snapshot(room)
            .await
            .unwrap()
            .has_member("late"));
        drop(runtime);

        let runtime = runtime_of(crate::DaemonApp::bootstrap(config).unwrap());
        let (members, invites) = runtime.list_session_members(room).unwrap();
        let members = members.iter().map(|m| m.user_id()).collect::<Vec<_>>();
        assert_eq!(members, [owner, "guest"]);
        let invites = invites
            .iter()
            .map(|i| (i.invite_id(), i.used_count(), i.is_revoked()))
            .collect::<Vec<_>>();
        assert_eq!(invites, [("used", 1, false), ("revoked", 0, true)]);
    }

    #[tokio::test]
    async fn row1291_create_session_no_default_agent_spawns_zero_agents_replays_cleanly_and_focuses_spawned_agent(
    ) {
        let worktree = crate::test_support::TestWorktree::new("row1291-no-default-agent");
        let config = crate::config::DaemonConfig::for_tests();
        let app = crate::DaemonApp::bootstrap(config.clone()).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            16,
        );
        let runtime = router.runtime_state();
        let response = runtime
            .create_session_response(
                worktree
                    .session_request()
                    .with_alias("dedicated")
                    .with_no_default_agent(true),
            )
            .await
            .unwrap();
        let LocalDaemonResponse::SessionCreated { session, agent, .. } = response else {
            panic!("expected SessionCreated");
        };
        assert!(agent.is_none(), "no default idle agent should be spawned");
        assert!(session.agents().is_empty());
        assert!(session.focused_agent_id().is_none());
        assert!(runtime.session_agents(session.id()).is_empty());

        let created_events = runtime
            .durable_state_store()
            .load_events_by_kind("session.created")
            .unwrap();
        let created_event = created_events
            .iter()
            .find(|event| event.subject_id.as_deref() == Some(session.id()))
            .expect("session.created event must exist");
        assert!(
            created_event.payload.get("default_agent").is_none(),
            "session.created durable event must omit default_agent when no_default_agent is set"
        );
        let session_id = session.id().to_string();
        let owner_user_id = session.owner_user_id().to_string();
        drop(runtime);
        drop(router);

        // Durable replay on restart must restore the empty Room cleanly without crashing.
        let replayed = crate::DaemonApp::bootstrap(config).unwrap();
        let restored = replayed.sessions().get_session(&session_id).unwrap();
        assert_eq!(restored.alias(), Some("dedicated"));
        assert!(replayed.agents().get_session_agents(&session_id).is_empty());

        // Spawning a specific agent (even after restart replay) leaves ONLY that agent, focused.
        let replayed_router =
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                std::sync::Arc::new(tokio::sync::Mutex::new(replayed)),
                16,
            );
        let replayed_runtime = replayed_router.runtime_state();
        let spawned = replayed_runtime
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                    .with_alias("specialist")
                    .with_owner_user_id(owner_user_id),
            )
            .await
            .unwrap();
        let after = replayed_runtime.session_agents(&session_id);
        assert_eq!(
            after.len(),
            1,
            "only the spawned agent should exist: {after:?}"
        );
        assert_eq!(after[0].id(), spawned.id());
        assert_eq!(after[0].alias(), Some("specialist"));
        let snapshot = replayed_runtime
            .session_snapshot(&session_id)
            .await
            .unwrap();
        assert_eq!(snapshot.focused_agent_id(), Some(spawned.id()));
    }

    #[tokio::test]
    async fn row1291_create_session_no_default_agent_rejects_setup_and_remote_placement() {
        let worktree = crate::test_support::TestWorktree::new("row1291-no-default-reject");
        let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            16,
        );
        let runtime = router.runtime_state();

        let with_setup = runtime
            .create_session_response(
                worktree
                    .session_request()
                    .with_no_default_agent(true)
                    .with_setup(crate::session::RoomSetupRequest {
                        git_init: true,
                        new_worktree: false,
                        publish: false,
                    }),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            with_setup.contains("no_default_agent") && with_setup.contains("setup"),
            "{with_setup}"
        );

        let with_kernel = runtime
            .create_session_response(
                worktree
                    .session_request()
                    .with_no_default_agent(true)
                    .with_kernel_ref("remote-kernel"),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            with_kernel.contains("no_default_agent") && with_kernel.contains("kernel_ref"),
            "{with_kernel}"
        );
    }

    #[tokio::test]
    async fn row2190_a_restart_keeps_workspace_links_and_a_detached_folder_stays_detached() {
        let config = crate::config::DaemonConfig::for_tests();
        let runtime_of = |app| {
            crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
                std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                16,
            )
            .runtime_state()
        };
        let runtime = runtime_of(crate::DaemonApp::bootstrap(config.clone()).unwrap());
        let worktree = crate::test_support::TestWorktree::new("row2190-links");
        let LocalDaemonResponse::SessionCreated { session, .. } = runtime
            .create_session_response(worktree.session_request())
            .await
            .unwrap()
        else {
            panic!("expected SessionCreated");
        };
        let (room, owner) = (session.id(), session.owner_user_id());
        let folder = std::path::Path::new("/work/shared");
        let detach =
            |link: &str| runtime.detach_workspace_link(room, link, owner.into(), Some(folder));
        for link in ["attached", "detached"] {
            runtime
                .create_workspace_link(room, link.into(), owner.into())
                .unwrap();
            runtime
                .attach_workspace_link(
                    room,
                    link,
                    owner.into(),
                    "machine".into(),
                    "kernel".into(),
                    folder.display().to_string(),
                    None,
                    None,
                )
                .unwrap();
        }
        detach("detached").unwrap();
        let tracked = crate::config::WorkspaceLiveSyncMode::Tracked;
        runtime
            .set_workspace_live_sync_mode(room, tracked, owner, None)
            .unwrap();

        // What cannot be stored does not happen.
        let connection =
            install_durable_event_failure(&runtime, "fail_link_update", "session.updated");
        assert!(detach("attached").is_err());
        connection
            .execute_batch("DROP TRIGGER fail_link_update;")
            .unwrap();
        let links_of = |runtime: &KernelRuntimeState| {
            let links = runtime.list_workspace_links(room).unwrap();
            links
                .iter()
                .map(|link| (link.name().to_string(), link.attachments().len()))
                .collect::<Vec<_>>()
        };
        let expected = [("attached".to_string(), 1), ("detached".to_string(), 0)];
        assert_eq!(links_of(&runtime), expected);
        drop(runtime);

        let runtime = runtime_of(crate::DaemonApp::bootstrap(config).unwrap());
        assert_eq!(links_of(&runtime), expected);
        let session = runtime.session_snapshot(room).await.unwrap();
        assert_eq!(session.workspace_live_sync_mode(), Some(tracked));

        // A link made after the restart is a link of its own: its folder goes to no older one.
        let (_, later) = runtime
            .create_workspace_link(room, "later".into(), owner.into())
            .unwrap();
        let (_, changed, _) = runtime
            .attach_workspace_link(
                room,
                "later",
                owner.into(),
                "machine".into(),
                "kernel".into(),
                "/work/other".into(),
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            (changed.name(), changed.link_id()),
            ("later", later.link_id())
        );
        let [attached, detached] = expected;
        let expected = [attached, detached, ("later".to_string(), 1)];
        assert_eq!(links_of(&runtime), expected);
        let links = runtime.list_workspace_links(room).unwrap();
        assert_eq!(links[0].attachments()[0].repo_root(), "/work/shared");
    }
}
