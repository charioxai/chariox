// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

pub type ProviderProcessRemovalResult = (
    String,
    Result<(bool, Option<String>), crate::error::DaemonError>,
);

pub struct AgentOutputSeenAck {
    pub session: crate::session::RuntimeSession,
    pub changed: bool,
}

impl KernelRuntimeState {
    pub async fn create_session_response(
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
            crate::session::SessionProjectSelection::Default {}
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

    pub async fn publish_created_session_response(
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

    pub async fn create_remote_session_response(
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

    pub async fn wait_for_slice_worker_ready(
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

    pub async fn create_sliced_session_response(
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

    pub async fn rollback_unpublished_session(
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

    pub async fn attach(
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

    pub async fn detach(
        &self,
        attachment_id: &str,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        let attachment = self.detach_attachment(attachment_id)?;
        self.refresh_kernel_browser_audience(&attachment).await?;
        Ok(attachment)
    }

    pub fn detach_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        self.owned.detach(attachment_id)
    }

    pub async fn focus_agent(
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

    pub async fn acknowledge_agent_output_seen(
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

    pub async fn cycle_agent_focus(
        &self,
        session_id: &str,
        caller_user_id: &str,
    ) -> Result<Option<crate::agent::AgentInstance>, DaemonError> {
        let agent = self.owned.cycle_agent_focus(session_id, caller_user_id)?;
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        self.bind_foreground_app(session_id).await;
        Ok(agent)
    }

    pub async fn alias_session(
        &self,
        session_id: &str,
        alias: String,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.owned.alias_session(session_id, alias)
    }

    pub async fn spawn_agent(
        &self,
        mut request: crate::agent::CreateAgentRequest,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        request.works_for_a_guest |= self.is_carried_out_elevated_for_a_guest();
        request.kernel_ref = self.settle_kernel_ref(request.kernel_ref.take()).await?;
        if request.kernel_ref.is_none() {
            self.check_child_directory(&request)?;
            let (request, checkout) = self.prepare_local_agent_worktree_placement(request)?;
            #[cfg(any(test, feature = "test-support"))]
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
    pub async fn place_agent_on_worker(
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
    pub fn check_child_directory(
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
    pub fn discard_unused_checkouts(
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
    pub fn prepare_local_agent_worktree_placement(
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

    pub async fn resolve_slice_worker_kernel_ref(
        &self,
        slice_ref: &str,
    ) -> Result<String, DaemonError> {
        let slice_ref = slice_ref.to_string();
        self.with_app_side_effect(move |app| app.slices().resolve_worker_kernel_ref(&slice_ref))
            .await
    }

    pub async fn ensure_slice_worktree_scope(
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

    pub async fn attach_slice_agent(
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

    pub async fn attach_slice_agents(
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

    pub async fn move_agent_to_remote(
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
        // Bind a displayed label before slice admission and keep that same identity
        // through a deferred Move, even if the directory changes during the turn.
        let (_, kernels) = self.owned.notification_inventory_projection.snapshot();
        let machine_ref = crate::runtime::kernel_gateway::names::move_target(&kernels, machine_ref)
            .map_err(|error| crate::agent_move::error(error.message()))?;
        let slice_admission = self
            .guard_slice_execution(
                Some(session_id),
                [(None, Some(machine_ref.as_str()))],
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
            None => machine_ref,
        };
        self.move_agent_transaction(session_id, local_agent, Some(worker_ref))
            .await
    }

    pub async fn move_agent_to_local(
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

    pub async fn destroy_agent_in_session(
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
    pub async fn destroy_agent(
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
    pub async fn destroy_one_agent(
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
    pub async fn destroy_agent_on_worker(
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
    pub async fn end_worker_execution(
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

    pub fn authorize_destroy(&self, cascade: bool) -> Result<(), DaemonError> {
        if cascade {
            self.authorize_current_external_response()
        } else {
            self.authorize_current_external_command()
        }
    }

    pub fn agents_leased_to_workers(&self, session_id: &str) -> Vec<crate::agent::AgentInstance> {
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
    pub async fn release_worker_leases(&self, agents: Vec<crate::agent::AgentInstance>) {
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
    pub fn release_worker_leases_in_background(&self, agents: Vec<crate::agent::AgentInstance>) {
        let state = self.clone();
        tokio::spawn(async move { state.release_worker_leases(agents).await });
    }

    pub fn remove_destroyed_agent_provider_processes(&self, provider_run_ids: Vec<String>) {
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

    pub fn remove_destroyed_agent_provider_processes_from_app(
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

    pub fn finish_destroyed_agent_provider_process_removal(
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

    pub async fn end_session(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.end_session_for(session_id, "runtime_end_session")
            .await
    }

    /// The archive's end carries its own reason: the same durable write marks the Room for the project's restore.
    pub async fn end_session_for_project_archive(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.end_session_for(session_id, crate::durable_state::PROJECT_ARCHIVE_END_REASON)
            .await
    }

    pub async fn end_session_for(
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
        let ended_agent_ids: Vec<String> = owned
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .map(|agent| {
                self.forget_agent_grants(agent.id());
                agent.id().to_string()
            })
            .collect();
        let worker_agents = self.agents_leased_to_workers(session_id);
        let (session, terminated_run_ids) = owned.end_session(session_id)?;
        // Hand up any open cards held by agents of the closed/archived Room so agents still
        // running in other Rooms never wait on an inactive creator.
        for agent_id in &ended_agent_ids {
            if let Err(error) = self.move_decisions_up(session_id, agent_id, None).await {
                tracing::warn!(
                    %error,
                    session_id,
                    agent_id,
                    "could not hand up held decisions when Room ended"
                );
            }
        }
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
        // Row 3025: notify cross-kernel followers immediately through the same shared path as
        // `delete_session` instead of waiting for the 30-second periodic lifecycle sweep.
        self.notify_lost_peer_follows();
        notification_availability?;
        Ok(session)
    }

    pub async fn delete_session_ref(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session_id = self
            .resolve_session_ref_id_for_delete(session_ref, workspace_id)
            .await?;
        self.delete_session_id(&session_id).await
    }

    /// Deletes a session by id with everything written in it, including a hidden one (an assistant's
    /// or a deployment copy's). Deleting a source Room also deletes all hidden deployment copies
    /// (live and retired) belonging to its workflow publications.
    pub async fn delete_session_id(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.delete_session(session_id, "runtime_delete_session")
            .await
    }

    pub async fn delete_session_id_with_reason(
        &self,
        session_id: &str,
        delete_reason: &'static str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.delete_session(session_id, delete_reason).await
    }

    async fn delete_session(
        &self,
        session_id: &str,
        delete_reason: &'static str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session_id = session_id.to_string();
        let owned = &self.owned;
        let session_before_delete = owned.session_store.get_session(&session_id)?;
        let room_was_active =
            session_before_delete.status() != crate::session::SessionStatus::Ended;
        let owned_publications: Vec<(String, String)> = if !session_before_delete.is_hidden() {
            session_before_delete
                .workflow_publications()
                .iter()
                .filter(|publication| {
                    !super::workflow_publication_runtime_lifecycle::is_deployment_copy(publication)
                })
                .map(|publication| {
                    (
                        publication.created_by_user_id().to_owned(),
                        publication.id().to_owned(),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        // Hold the deployment-copy cleanup lock before removing a source Room with publications
        // so background orphan reconciliation cannot race between removing the source Room and
        // deleting its copies. Hidden deployment copies never hold `owned_publications`, so this
        // never re-enters.
        let _copy_cleanup_guard = if owned_publications.is_empty() {
            None
        } else {
            Some(self.owned.deployment_copy_cleanup_lock.lock().await)
        };
        let mut agent_id_set: BTreeSet<String> = session_before_delete
            .agents()
            .iter()
            .map(|agent| agent.id().to_string())
            .collect();
        for agent in owned.agent_store.get_session_agents(&session_id) {
            agent_id_set.insert(agent.id().to_string());
        }
        let room_agent_id_set: std::collections::HashSet<String> =
            agent_id_set.iter().cloned().collect();
        let agent_ids: Vec<String> = agent_id_set.into_iter().collect();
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
        if !room_was_active {
            // Deleting an already closed/archived Room leaves agents in other Rooms alive and
            // clears only their dormant creator edge before `session.deleted` is recorded. Any
            // failure aborts before `session.deleted` is written so it can be retried safely.
            self.detach_cross_room_children_of_ended_room(
                &session_id,
                session_before_delete.agents(),
            )
            .await?;
        }
        self.append_session_durable_event("session.deleted", &durable_session, delete_reason)
            .await?;
        // Only AFTER `session.deleted` is durably stored do we collect and mark cross-room
        // agents taken by deleting an active Room, so a failed `session.deleted` write or a stop
        // beforehand never marks or ends any agent in another Room.
        let (cross_room_taken, cross_room_mark_sequence) = if room_was_active {
            let taken =
                self.cross_room_agents_taken_for_room_agents(&session_id, &room_agent_id_set);
            let mark_seq = if !taken.is_empty() {
                match self.mark_room_deletion_cross_room_agents(
                    &session_id,
                    &room_agent_id_set,
                    &taken,
                ) {
                    Ok(seq) => seq,
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            session_id = %session_id,
                            "could not write subtree deletion recovery mark after session.deleted"
                        );
                        None
                    }
                }
            } else {
                None
            };
            (taken, mark_seq)
        } else {
            (Vec::new(), None)
        };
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
        if room_was_active && !cross_room_taken.is_empty() {
            self.destroy_cross_room_agents_for_deleted_room(
                &session_id,
                &room_agent_id_set,
                cross_room_mark_sequence,
                &cross_room_taken,
            )
            .await;
        }
        // Row 2594: now that the session is gone from active stores and all its provider runs
        // have stopped, purge every remaining stored copy of its words (operational history,
        // FTS search index, archive outbox, handoff briefs, artifacts/blobs, legacy transcripts,
        // and write-ahead files). If any store cannot finish, fail clearly naming what remains.
        let storage_purge = self
            .purge_deleted_session_storage(&session_id, &agent_ids)
            .await
            .map(|_| ());
        if storage_purge.is_err()
            && delete_reason == crate::durable_state::session_purge::DEPLOYMENT_COPY_DELETE_REASON
        {
            self.owned
                .deleted_deployment_copy_purge_pending
                .store(true, std::sync::atomic::Ordering::Release);
        }
        // Row 2594 / Row 3025: after scrubbing any pending outbox words, notify cross-kernel
        // followers immediately that this Room's agents are gone (`source_lost`).
        self.notify_lost_peer_follows();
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
        drop(_vault_observation_guard);
        let copy_delete = if owned_publications.is_empty() {
            Ok(())
        } else {
            let result = Box::pin(
                super::workflow_publication_runtime_lifecycle::delete_deployment_copies_for_publications_locked(
                    self,
                    &session_id,
                    &owned_publications,
                ),
            )
            .await;
            if result.is_err() {
                self.owned
                    .deleted_deployment_copy_purge_pending
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            result
        };
        drop(_copy_cleanup_guard);
        storage_purge?;
        copy_delete?;
        notification_availability?;
        Ok(session)
    }

    /// Row 2594: finishes purging leftovers of an already-deleted conversation (confirmed by a
    /// durable `session.deleted` mark) when the caller deletes it again by ID, including any
    /// remaining hidden deployment copies of its publications recorded on the tombstone.
    pub async fn purge_previously_deleted_session(
        &self,
        session_id: &str,
        tombstone: crate::session::RuntimeSession,
        agent_ids: &[String],
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let removed = self
            .purge_deleted_session_storage(session_id, agent_ids)
            .await?;
        if !tombstone.is_hidden() {
            let durable = self.owned.durable_state_store.clone();
            let sid = session_id.to_string();
            let deleted_publications = tokio::task::spawn_blocking(move || {
                durable.deleted_session_publication_marks(&sid)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "durable_state.deleted_session_publication_marks",
                message: error.to_string(),
            })??;
            if !deleted_publications.is_empty() {
                let _copy_cleanup_guard = self.owned.deployment_copy_cleanup_lock.lock().await;
                let copy_delete = Box::pin(
                    super::workflow_publication_runtime_lifecycle::delete_deployment_copies_for_publications_locked(
                        self,
                        session_id,
                        &deleted_publications,
                    ),
                )
                .await;
                drop(_copy_cleanup_guard);
                if copy_delete.is_err() {
                    self.owned
                        .deleted_deployment_copy_purge_pending
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                copy_delete?;
            }
        }
        if removed > 0 {
            crate::logging::info_with_fields(
                "session.delete",
                "removed remaining rows for previously deleted conversation",
                serde_json::json!({ "removed_rows": removed }),
            );
        } else {
            crate::logging::info_with_fields(
                "session.delete",
                "nothing was left for previously deleted conversation",
                serde_json::json!({ "removed_rows": 0 }),
            );
        }
        Ok(tombstone)
    }

    /// Finishes purging any deleted hidden deployment copy whose previous purge failed or was
    /// interrupted after `session.deleted` was written. Runs once per kernel start (and again
    /// after any deployment-copy purge error) while holding the deployment-copy cleanup lock.
    pub async fn finish_incomplete_deleted_deployment_copy_purges(&self) -> bool {
        let durable = self.owned.durable_state_store.clone();
        let tombstones = match tokio::task::spawn_blocking(move || {
            durable.deleted_deployment_copy_tombstones()
        })
        .await
        {
            Ok(Ok(tombstones)) => tombstones,
            Ok(Err(error)) => {
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to inspect deleted deployment copy tombstones for pending storage purge",
                    serde_json::json!({ "error": error.to_string() }),
                );
                return false;
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "deleted deployment copy tombstone scan task failed",
                    serde_json::json!({ "error": error.to_string() }),
                );
                return false;
            }
        };
        let mut all_clean = true;
        for (session_id, tombstone, agent_ids) in tombstones {
            let needs_purge = match self
                .deleted_session_has_remaining_storage(&session_id, &agent_ids)
                .await
            {
                Ok(needs) => needs,
                Err(error) => {
                    all_clean = false;
                    crate::logging::warn_with_fields(
                        "daemon.publication_runtime",
                        "failed to check remaining storage for deleted deployment copy",
                        serde_json::json!({
                            "session_id": session_id,
                            "error": error.to_string(),
                        }),
                    );
                    continue;
                }
            };
            if !needs_purge {
                continue;
            }
            if let Err(error) = self
                .purge_previously_deleted_session(&session_id, tombstone, &agent_ids)
                .await
            {
                all_clean = false;
                crate::logging::warn_with_fields(
                    "daemon.publication_runtime",
                    "failed to finish purging deleted deployment copy storage; will retry",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        all_clean
    }

    async fn deleted_session_has_remaining_storage(
        &self,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<bool, DaemonError> {
        let durable = self.owned.durable_state_store.clone();
        let history = self.owned.operational_history_store.clone();
        let config = self.owned.config_projection.snapshot();
        let session_id_owned = session_id.to_string();
        let agent_ids_owned = agent_ids.to_vec();
        tokio::task::spawn_blocking(move || {
            if durable.has_unpurged_deleted_session_rows(&session_id_owned, &agent_ids_owned)? {
                return Ok(true);
            }
            if history.has_session_history_rows(&session_id_owned, &agent_ids_owned)? {
                return Ok(true);
            }
            let artifact_index = config.operational_artifact_index_path();
            if artifact_index.exists()
                && crate::artifacts::OperationalArtifactStore::open(
                    config.operational_artifact_root(),
                    artifact_index,
                )?
                .has_session_artifacts(&session_id_owned)?
            {
                return Ok(true);
            }
            let legacy_root = config.session_history_root();
            if legacy_root.exists()
                && crate::history::SessionHistoryStore::new(legacy_root)?
                    .has_session_files(&session_id_owned)?
            {
                return Ok(true);
            }
            Ok(false)
        })
        .await
        .map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "check deleted conversation remaining storage",
            message: error.to_string(),
        })?
    }

    async fn purge_deleted_session_storage(
        &self,
        session_id: &str,
        agent_ids: &[String],
    ) -> Result<usize, DaemonError> {
        let durable = self.owned.durable_state_store.clone();
        let history = self.owned.operational_history_store.clone();
        let config = self.owned.config_projection.snapshot();
        let session_id_owned = session_id.to_string();
        let agent_ids_owned = agent_ids.to_vec();
        let foreign_live_agents: BTreeSet<String> = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| agent.session_id() != session_id)
            .map(|agent| agent.id().to_owned())
            .collect();
        tokio::task::spawn_blocking(move || {
            let mut remaining = Vec::new();
            let mut total_removed = 0usize;
            // Decide the owned agent list ONCE across both live agent_store and durable state
            // before either store deletes anything, and pass the exact same list to both stores.
            let owned_agents = match durable.resolve_owned_session_agents(
                &session_id_owned,
                &agent_ids_owned,
                &foreign_live_agents,
            ) {
                Ok(owned) => owned,
                Err(error) => {
                    remaining.push(format!(
                        "durable state ({}): {error}",
                        durable.path().display()
                    ));
                    Vec::new()
                }
            };
            match durable.purge_deleted_session_rows(
                &config.daemon_id,
                &session_id_owned,
                &owned_agents,
            ) {
                Ok(rows) => total_removed += rows,
                Err(error) => remaining.push(format!(
                    "durable state ({}): {error}",
                    durable.path().display()
                )),
            }
            match history.purge_session_history(&session_id_owned, &owned_agents) {
                Ok(stats) => total_removed += stats.total_rows(),
                Err(error) => remaining.push(format!(
                    "operational history ({}): {error}",
                    history.path().display()
                )),
            }
            let artifact_index = config.operational_artifact_index_path();
            if artifact_index.exists() {
                match crate::artifacts::OperationalArtifactStore::open(
                    config.operational_artifact_root(),
                    artifact_index.clone(),
                )
                .and_then(|store| store.purge_session_artifacts(&session_id_owned))
                {
                    Ok(rows) => total_removed += rows,
                    Err(error) => remaining.push(format!(
                        "session artifacts ({}): {error}",
                        artifact_index.display()
                    )),
                }
            }
            let legacy_root = config.session_history_root();
            if legacy_root.exists() {
                match crate::history::SessionHistoryStore::new(legacy_root.clone())
                    .and_then(|store| store.delete_session_files(&session_id_owned))
                {
                    Ok(files) => total_removed += files,
                    Err(error) => remaining.push(format!(
                        "legacy session transcript files ({}): {error}",
                        legacy_root.display()
                    )),
                }
            }
            if remaining.is_empty() {
                Ok(total_removed)
            } else {
                Err(DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id_owned),
                    operation: "purge deleted conversation",
                    message: format!(
                        "conversation deleted from active state, but remaining stored data could not be removed; delete it again once the issue clears: {}",
                        remaining.join("; ")
                    ),
                })
            }
        })
        .await
        .map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: Some(session_id.to_string()),
            operation: "purge deleted conversation",
            message: format!(
                "conversation purge task failed; stored history may remain, delete it again: {error}"
            ),
        })?
    }

    pub async fn stop_managed_environment_for_session_lifecycle(&self, session_id: &str) {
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

    pub async fn detach_session_slices(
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

    pub async fn delete_current_kernel_sessions(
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
pub struct UnpublishedSessionPublicationProgress {
    pub project_created: bool,
}

pub struct UnpublishedSessionGuard {
    pub store: crate::session::SessionStateStore,
    pub session_id: String,
    pub spawned_agent: Option<(String, String)>,
    pub resolved: bool,
}

impl UnpublishedSessionGuard {
    pub fn new(store: &crate::session::SessionStateStore, session_id: &str) -> Self {
        Self {
            store: store.clone(),
            session_id: session_id.to_string(),
            spawned_agent: None,
            resolved: false,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn track_agent(&mut self, agent: &crate::agent::AgentInstance) {
        self.spawned_agent = Some((agent.id().to_string(), agent.owner_user_id().to_string()));
    }

    pub fn take_agent(&mut self) -> Option<(String, String)> {
        self.spawned_agent.take()
    }

    pub fn publish(&mut self) {
        self.resolve();
    }

    pub fn rollback_store(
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

    pub fn resolve(&mut self) {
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

pub fn prepare_local_session_worktree_placement(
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

pub fn canonicalize_session_workspace(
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

pub fn codex_linux_slice_live_sync_request(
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

pub fn is_codex_linux_local_docker_slice_session(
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

pub fn session_request_provider(request: &crate::session::CreateSessionRequest) -> Option<&str> {
    request
        .agent_defaults
        .as_ref()
        .map(|defaults| defaults.provider.as_str())
        .filter(|provider| !provider.trim().is_empty() && *provider != "default")
}

pub fn kernel_ref_matches_local_config(
    config: &crate::config::DaemonConfig,
    kernel_ref: &str,
) -> bool {
    let kernel_ref = kernel_ref.trim();
    !kernel_ref.is_empty() && config.daemon_id == kernel_ref
}

pub fn slice_worker_ready(slice: &crate::slice::SliceRecord, provider: Option<&str>) -> bool {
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
pub async fn end_agent_processes(session_id: &str, agent_id: &str) -> Result<(), DaemonError> {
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
