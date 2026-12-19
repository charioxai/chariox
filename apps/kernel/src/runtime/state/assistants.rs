//! Row 1134: the person's assistants on this machine (`docs/ASSISTANTS.md`). An assistant's thread is
//! a hidden Room of its own; this module keeps the records on those Rooms: who is the default, names,
//! and what clients see. Creating the thread's Room goes through `CreateSession`
//! (`interactive_command_dispatcher`), so an assistant is set up exactly as a Room is.
use super::*;
use crate::local::{AssistantChoices, AssistantView, AssistantsResult};
use crate::runtime::command::{command_caller_user_id, KernelCommand};
use crate::session::{
    CreateSessionRequest, RuntimeSession, SessionAgentDefaults, SessionAssistant,
};

/// Making a default and checking for one are one step: two clients sending a first prompt at once
/// get the same assistant.
pub(crate) static DEFAULT_ASSISTANT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn refused(message: impl Into<String>) -> DaemonError {
    crate::room_exec::error("assistant_refused", message)
}

impl KernelRuntimeState {
    /// Only the machine's owner, or an agent acting as the owner, keeps assistants.
    pub(crate) fn check_assistant_caller(
        &self,
        command: &KernelCommand,
    ) -> Result<String, DaemonError> {
        let owner = command_caller_user_id(command);
        if !self.is_gateway_owner(&owner) {
            return Err(refused("only this machine's owner keeps its assistants"));
        }
        Ok(owner)
    }

    /// The hidden Room that will host a new assistant's thread: its own folder, the composer's
    /// choices, and no provider permission prompts.
    pub(crate) fn assistant_session_request(
        &self,
        owner: String,
        name: Option<String>,
        choices: AssistantChoices,
    ) -> Result<CreateSessionRequest, DaemonError> {
        let name = match name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
        {
            Some(name) => name,
            None => self.next_assistant_name(),
        };
        if name.chars().count() > 80 {
            return Err(refused("an assistant's name is at most 80 characters"));
        }
        let assistant = SessionAssistant::new(name);
        let folder = self.assistant_folder(&assistant.assistant_id);
        std::fs::create_dir_all(&folder).map_err(|error| {
            refused(format!(
                "could not make the assistant's folder {}: {error}",
                folder.display()
            ))
        })?;
        let folder = folder.to_string_lossy().into_owned();
        let mut request = CreateSessionRequest::new(folder.clone(), folder)
            .with_hidden(true)
            .with_agent_defaults(SessionAgentDefaults {
                provider: choices.provider,
                model: choices.model,
                effort: choices.effort,
                account_profile: choices.account_profile,
                execution_mode: Some(crate::provider::AgentExecutionMode::Build),
                permission_level: Some(crate::provider::AgentPermissionLevel::Yolo),
                ..SessionAgentDefaults::default()
            });
        request.owner_user_id = owner;
        request.no_subscribe = true;
        request.assistant = Some(assistant);
        Ok(request)
    }

    /// `<Chariox home>/assistants/<id>`: beside the configuration, outside the folders agents never reach.
    fn assistant_folder(&self, assistant_id: &str) -> std::path::PathBuf {
        let config = self.owned.config_projection.snapshot();
        config
            .user_config_path()
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default()
            .join("assistants")
            .join(assistant_id)
    }

    fn next_assistant_name(&self) -> String {
        let taken: Vec<String> = self
            .assistant_rooms()
            .iter()
            .filter_map(|room| room.assistant().map(|a| a.name.clone()))
            .collect();
        (1..)
            .map(|n| {
                if n == 1 {
                    "Assistant".to_owned()
                } else {
                    format!("Assistant {n}")
                }
            })
            .find(|name| !taken.contains(name))
            .expect("an unused name")
    }

    /// The Rooms of this machine's assistants, each read whole: the store keeps a Room's agents and
    /// prompt state apart, and the view needs both.
    fn assistant_rooms(&self) -> Vec<RuntimeSession> {
        let mut rooms: Vec<RuntimeSession> = self
            .owned
            .session_store
            .list_all_sessions()
            .into_iter()
            .filter(|room| room.assistant().is_some())
            .filter_map(|room| {
                self.owned
                    .session_snapshot_without_projection_update(room.id())
                    .ok()
            })
            .collect();
        rooms.sort_by_key(RuntimeSession::created_at_ms);
        rooms
    }

    /// The Room a message between agents names: a visible Room by id or alias, or an assistant's
    /// thread Room by its id (hidden from Room lists, but assistants talk to each other).
    pub(crate) fn room_for_messages(&self, room: &str) -> Result<RuntimeSession, DaemonError> {
        let sessions = self.owned.session_store.read();
        sessions.resolve_session_ref(room, None).or_else(|error| {
            sessions
                .get_session(room.trim())
                .ok()
                .filter(|session| session.assistant().is_some())
                .ok_or(error)
        })
    }

    /// The Room that hosts the thread of `assistant_id`.
    pub(crate) fn assistant_room(&self, assistant_id: &str) -> Result<RuntimeSession, DaemonError> {
        self.assistant_rooms()
            .into_iter()
            .find(|room| {
                room.assistant()
                    .is_some_and(|a| a.assistant_id == assistant_id)
            })
            .ok_or_else(|| refused(format!("this machine has no assistant {assistant_id}")))
    }

    pub(crate) fn assistant_view(&self, room: &RuntimeSession) -> Option<AssistantView> {
        crate::runtime::assistant_view::assistant_view_of(room, &self.assistant_machine_alias())
    }

    fn assistant_machine_alias(&self) -> String {
        self.machine_name().unwrap_or_else(|| "this machine".into())
    }

    pub(crate) fn list_assistants(&self) -> Vec<AssistantView> {
        self.assistant_rooms()
            .iter()
            .filter(|room| {
                room.agents()
                    .first()
                    .is_some_and(|agent| !agent.hidden() && !agent.archived())
            })
            .filter_map(|room| self.assistant_view(room))
            .collect()
    }

    /// This machine's default assistant, if it has one (resolved across all assistant rooms,
    /// including hidden ones, so hiding the default never clobbers its default status).
    pub(crate) fn default_assistant(&self) -> Option<AssistantView> {
        self.assistant_rooms()
            .iter()
            .filter_map(|room| self.assistant_view(room))
            .find(|assistant| assistant.is_default)
    }

    /// Makes `assistant_id` this machine's default and clears the others here.
    pub(crate) async fn set_default_assistant(
        &self,
        assistant_id: &str,
    ) -> Result<AssistantsResult, DaemonError> {
        self.assistant_room(assistant_id)?;
        let now = crate::session::unix_epoch_ms();
        for room in self.assistant_rooms() {
            let target = room
                .assistant()
                .is_some_and(|a| a.assistant_id == assistant_id);
            let since = target.then_some(now);
            if room.assistant().map(|a| a.default_since_ms) == Some(since) {
                continue;
            }
            self.update_assistant(
                room.id(),
                |assistant| assistant.default_since_ms = since,
                "assistant_default_changed",
            )
            .await?;
        }
        let room = self.assistant_room(assistant_id)?;
        Ok(AssistantsResult::Updated {
            assistant: self
                .assistant_view(&room)
                .ok_or_else(|| refused("the assistant has no thread"))?,
        })
    }

    pub(crate) async fn rename_assistant(
        &self,
        assistant_id: &str,
        name: &str,
    ) -> Result<AssistantsResult, DaemonError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(refused("an assistant's name is 1 to 80 characters"));
        }
        let room = self.assistant_room(assistant_id)?;
        let room = self
            .update_assistant(
                room.id(),
                |assistant| assistant.name = name.to_owned(),
                "assistant_renamed",
            )
            .await?;
        Ok(AssistantsResult::Updated {
            assistant: self
                .assistant_view(&room)
                .ok_or_else(|| refused("the assistant has no thread"))?,
        })
    }

    /// After its Room is deleted, the assistant's folder goes too.
    pub(crate) fn remove_assistant_folder(&self, assistant_id: &str) {
        let folder = self.assistant_folder(assistant_id);
        if let Err(error) = std::fs::remove_dir_all(&folder) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, folder = %folder.display(), "could not remove a deleted assistant's folder");
            }
        }
    }

    async fn update_assistant(
        &self,
        session_id: &str,
        change: impl FnOnce(&mut SessionAssistant),
        reason: &'static str,
    ) -> Result<RuntimeSession, DaemonError> {
        {
            let mut sessions = self.owned.session_store.write();
            let mut session = sessions.get_session(session_id)?;
            let assistant = session
                .assistant_mut()
                .ok_or_else(|| refused("that Room hosts no assistant"))?;
            change(assistant);
            sessions.restore_session(session);
        }
        let session = self
            .owned
            .session_snapshot_without_projection_update(session_id)?;
        self.append_session_durable_event("session.updated", &session, reason)
            .await?;
        self.owned.runtime_projection_changes.record_change();
        Ok(session)
    }

    /// Triggers an idempotent background provider pre-warm when a client attaches to an Assistant's
    /// thread Room. Ordinary Rooms never pre-warm on attach.
    pub(crate) fn maybe_prewarm_assistant_session(&self, session_id: &str) {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return;
        }
        let agent_id = session.focused_agent_id().map(str::to_owned).or_else(|| {
            self.owned
                .agent_store
                .get_session_agents(session_id)
                .into_iter()
                .next()
                .map(|agent| agent.id().to_owned())
        });
        if let Some(agent_id) = agent_id {
            self.spawn_assistant_provider_prewarm(session_id, &agent_id);
        }
    }

    /// Starts an Assistant's provider process in the background so cold Turn 1 reuses an already
    /// warm run. Safe to call repeatedly (`Create`, `EnsureDefault`, `AttachToSession`): coalesces
    /// via `assistant_prewarm_claims`, `provider_store`, and `provider_runtime_lanes`, and silently
    /// defers if the Vault is locked or the provider account is not ready yet.
    pub(crate) fn spawn_assistant_provider_prewarm(&self, session_id: &str, agent_id: &str) {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return;
        }
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return;
        };
        if agent.session_id() != session_id
            || agent.hidden()
            || agent.archived()
            || agent.remote_execution().is_some()
        {
            return;
        }
        if self
            .owned
            .prompt_state_owner
            .has_any_active_prompt(&session)
        {
            return;
        }
        if self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .is_some_and(|run| {
                matches!(
                    run.state(),
                    crate::provider::ProviderRunState::Starting
                        | crate::provider::ProviderRunState::Running
                ) && !super::agent_settings_change::run_profile_is_stale_for_agent(&run, &agent)
            })
        {
            return;
        }
        let Some(claim) = AssistantPrewarmClaim::try_acquire(
            Arc::clone(&self.assistant_prewarm_claims),
            agent_id.to_owned(),
        ) else {
            return;
        };
        let state = self.clone();
        let session_id = session_id.to_owned();
        let agent_id = agent_id.to_owned();
        tokio::spawn(async move {
            let _claim = claim;
            state
                .run_assistant_provider_prewarm(&session_id, &agent_id)
                .await;
        });
    }

    async fn run_assistant_provider_prewarm(&self, session_id: &str, agent_id: &str) {
        let Some(request) = self.build_assistant_prewarm_launch_request(session_id, agent_id)
        else {
            return;
        };
        let launch_request = match self
            .prepare_provider_launch_request_if_vault_unlocked(request)
            .await
        {
            Ok(request) => request,
            Err(error) => {
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "skipping assistant provider pre-warm until credentials are available",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "reason": error.to_string(),
                    }),
                );
                return;
            }
        };
        let start_outcome = self
            .with_app_side_effect(|app| {
                self.start_assistant_prewarm_run(app, session_id, agent_id, launch_request)
            })
            .await;
        let (started, runtime_init_delay_ms) = match start_outcome {
            Ok(Some(started)) => started,
            Ok(None) => return,
            Err(error) => {
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "assistant provider pre-warm start skipped",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "reason": error.to_string(),
                    }),
                );
                return;
            }
        };

        if runtime_init_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(runtime_init_delay_ms)).await;
        }
        if !self.assistant_prewarm_run_still_starting(session_id, started.run.id()) {
            let _ = self.retire_provider_run_process(started.run.id()).await;
            return;
        }

        let run = started.run.clone();
        let provider_credential_env = started.provider_credential_env.clone();
        let binding_state = self.clone();
        let binding = tokio::task::spawn_blocking(move || {
            binding_state.initialize_provider_runtime_binding(&run, &provider_credential_env)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "prewarm assistant provider runtime",
            message: error.to_string(),
        });

        match binding {
            Ok(Ok(binding)) => {
                if !self.assistant_prewarm_run_still_starting(session_id, started.run.id()) {
                    drop(binding);
                    let _ = self.retire_provider_run_process(started.run.id()).await;
                    return;
                }
                self.finish_provider_launch(&started, binding).await;
            }
            Ok(Err(error)) | Err(error) => {
                self.cleanup_failed_assistant_prewarm(session_id, agent_id, &started, &error)
                    .await;
            }
        }
    }

    fn build_assistant_prewarm_launch_request(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<crate::provider::LaunchProviderRequest> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return None;
        }
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        if agent.session_id() != session_id
            || agent.hidden()
            || agent.archived()
            || agent.remote_execution().is_some()
        {
            return None;
        }
        if self
            .owned
            .prompt_state_owner
            .has_any_active_prompt(&session)
        {
            return None;
        }
        let config = self.owned.config_projection.snapshot();
        let provider = crate::provider::provider_id_for_launch(agent.provider());
        let adapter_key = crate::provider::adapter_key_for_provider(provider);
        let effective_config = self.owned.agent_store.effective_execution_config(
            &session,
            &agent,
            &self.owned.session_store,
        );
        let directory = agent.worktree_id().unwrap_or_else(|| session.worktree_id());
        let request = crate::provider::LaunchProviderRequest::new(
            session_id,
            adapter_key,
            provider,
            agent.provider_account_profile(),
            agent.model().unwrap_or("default"),
        )
        .with_agent_id(agent.id().to_owned())
        .with_variant(agent.effort().map(str::to_owned))
        .with_service_tier(agent.service_tier().map(str::to_owned))
        .with_execution_mode(effective_config.mode)
        .with_permission_level(effective_config.permission_level)
        .with_workspace_live_sync_mode(
            crate::provider::provider_workspace_live_sync_mode_for_session(
                provider,
                &config,
                Some(&session),
            ),
        )
        .with_working_directory(PathBuf::from(directory));
        Some(request)
    }

    fn start_assistant_prewarm_run(
        &self,
        app: &mut DaemonApp,
        session_id: &str,
        agent_id: &str,
        launch_request: crate::provider::LaunchProviderRequest,
    ) -> Result<Option<(crate::app::StartedProviderLaunch, u64)>, DaemonError> {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return Ok(None);
        };
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return Ok(None);
        }
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return Ok(None);
        };
        if agent.session_id() != session_id
            || agent.hidden()
            || agent.archived()
            || agent.remote_execution().is_some()
        {
            return Ok(None);
        }
        if self
            .owned
            .prompt_state_owner
            .has_any_active_prompt(&session)
        {
            return Ok(None);
        }
        if let Some(existing) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        {
            match existing.state() {
                crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running => return Ok(None),
                crate::provider::ProviderRunState::Parked => {
                    let resumed = self
                        .owned
                        .provider_store
                        .resume_run_detached(existing.id())?;
                    self.owned.provider_run_projection.update(resumed);
                    return Ok(None);
                }
                crate::provider::ProviderRunState::Ended => {}
            }
        }
        let config = self.owned.config_projection.snapshot();
        let started = self.owned.start_provider_launch(launch_request)?;
        let run = started.run.clone();
        if let Some(previous_active_run_id) = started.previous_active_run_id.as_deref() {
            if let Ok(previous_run) = self.owned.provider_store.get_run(previous_active_run_id) {
                self.owned.provider_run_projection.update(previous_run);
            }
        }
        if run.endpoint_mode() == crate::provider::AgentEndpointMode::Managed {
            if let Err(error) = crate::app::ProviderLaunchProcessRuntime::new(app)
                .spawn_for_launch_with_credentials(&run, &started.provider_credential_env)
            {
                if let Ok(outcome) = self
                    .owned
                    .provider_store
                    .terminate_run_provider_only(run.session_id(), run.id())
                {
                    let _ = self.owned.clear_active_provider_run_session_pointer(
                        run.session_id(),
                        outcome.run().id(),
                    );
                    self.owned
                        .provider_run_projection
                        .update(outcome.into_run());
                }
                return Err(error);
            }
        }
        self.owned.provider_run_projection.update(run);
        Ok(Some((started, config.provider_runtime_init_delay_ms)))
    }

    fn assistant_prewarm_run_still_starting(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> bool {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return false;
        };
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return false;
        }
        self.owned
            .provider_store
            .get_run(provider_run_id)
            .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Starting)
    }

    async fn cleanup_failed_assistant_prewarm(
        &self,
        session_id: &str,
        agent_id: &str,
        started: &crate::app::StartedProviderLaunch,
        error: &DaemonError,
    ) {
        crate::logging::debug_with_fields(
            "daemon.provider",
            "assistant provider pre-warm failed silently",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "provider_run_id": started.run.id(),
                "error": error.to_string(),
            }),
        );
        let _permit = self.provider_runtime_lanes.acquire(started.run.id()).await;
        let _ = self.retire_provider_run_process(started.run.id()).await;
        self.owned.provider_store.clear_runtime(started.run.id());
        if let Ok(outcome) = self
            .owned
            .provider_store
            .terminate_run_provider_only(started.run.session_id(), started.run.id())
        {
            let _ = self.owned.clear_active_provider_run_session_pointer(
                started.run.session_id(),
                outcome.run().id(),
            );
            self.owned
                .provider_run_projection
                .update(outcome.into_run());
        }
        let has_queued_prompt = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .is_some_and(|session| {
                self.owned
                    .prompt_state_owner
                    .peek_next_queued_prompt(&session, agent_id)
                    .is_some()
            });
        if has_queued_prompt {
            let mut dispatches = WorkflowPromptDispatches::default();
            dispatches
                .project_queue_promotions
                .push((session_id.to_owned(), agent_id.to_owned()));
            self.spawn_workflow_prompt_dispatches(dispatches);
        }
    }
}

struct AssistantPrewarmClaim {
    agent_id: String,
    claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
}

impl AssistantPrewarmClaim {
    fn try_acquire(
        claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
        agent_id: String,
    ) -> Option<Self> {
        let mut guard = claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.insert(agent_id.clone()) {
            return None;
        }
        drop(guard);
        Some(Self { agent_id, claims })
    }
}

impl Drop for AssistantPrewarmClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.agent_id);
    }
}
