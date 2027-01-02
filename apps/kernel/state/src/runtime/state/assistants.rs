// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
pub static DEFAULT_ASSISTANT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn refused(message: impl Into<String>) -> DaemonError {
    crate::room_exec::error("assistant_refused", message)
}

fn validate_after_ms(after_ms: u64) -> Result<(), DaemonError> {
    if after_ms >= i64::MAX as u64 {
        return Err(refused("default timestamp exceeds supported range"));
    }
    Ok(())
}

impl KernelRuntimeState {
    /// Only the machine's owner, or an agent acting as the owner, keeps assistants.
    pub fn check_assistant_caller(&self, command: &KernelCommand) -> Result<String, DaemonError> {
        let owner = command_caller_user_id(command);
        if !self.is_gateway_owner(&owner) {
            return Err(refused("only this machine's owner keeps its assistants"));
        }
        Ok(owner)
    }

    /// The hidden Room that will host a new assistant's thread: its own folder, the composer's
    /// choices, and no provider permission prompts.
    pub fn assistant_session_request(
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
    pub fn room_for_messages(&self, room: &str) -> Result<RuntimeSession, DaemonError> {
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
    pub fn assistant_room(&self, assistant_id: &str) -> Result<RuntimeSession, DaemonError> {
        self.assistant_rooms()
            .into_iter()
            .find(|room| {
                room.assistant()
                    .is_some_and(|a| a.assistant_id == assistant_id)
            })
            .ok_or_else(|| refused(format!("this machine has no assistant {assistant_id}")))
    }

    pub fn assistant_view(&self, room: &RuntimeSession) -> Option<AssistantView> {
        crate::runtime::assistant_view::assistant_view_of(room, &self.assistant_machine_alias())
    }

    fn assistant_machine_alias(&self) -> String {
        self.machine_name().unwrap_or_else(|| "this machine".into())
    }

    fn is_visible_assistant_room(room: &RuntimeSession) -> bool {
        room.agents()
            .iter()
            .find(|agent| room.is_assistant_agent(agent))
            .is_some_and(|agent| !agent.hidden() && !agent.archived())
    }

    /// This machine's assistants as `person` sees them. Each person has a default of their own, so
    /// another person's default is listed without the mark. When `person` has a stored default
    /// here that is currently hidden, their first visible assistant stands in as default
    /// (`default_since_ms: Some(0)` so an explicit default on another machine still wins) without
    /// clobbering the hidden default's stored flag. If `person` has never set a default on this
    /// machine, none is marked default until they set one or prompt via `ensure_default`.
    pub fn list_assistants(&self, person: &str) -> Vec<AssistantView> {
        let mut views = Vec::new();
        let mut first_own = None;
        let mut has_visible_default = false;
        for room in self
            .assistant_rooms()
            .iter()
            .filter(|room| Self::is_visible_assistant_room(room))
        {
            let Some(mut view) = self.assistant_view(room) else {
                continue;
            };
            let own = self.acts_for_room_owner(room, person);
            if own {
                if first_own.is_none() {
                    first_own = Some(views.len());
                }
                if view.is_default {
                    has_visible_default = true;
                }
            } else {
                view.is_default = false;
                view.default_since_ms = None;
            }
            views.push(view);
        }
        if !has_visible_default && self.default_assistant(person).is_some() {
            if let Some(index) = first_own {
                views[index].is_default = true;
                views[index].default_since_ms = Some(0);
            }
        }
        views
    }

    /// The Rooms of the assistants `person` can prompt: the rule every Room has for its owner.
    fn own_assistant_rooms(&self, person: &str) -> Vec<RuntimeSession> {
        let mut rooms = self.assistant_rooms();
        rooms.retain(|room| self.acts_for_room_owner(room, person));
        rooms
    }

    /// The default assistant of `person` here, if they have one (resolved across all their
    /// assistant rooms, including hidden ones, so hiding the default never clobbers its default
    /// status).
    pub fn default_assistant(&self, person: &str) -> Option<AssistantView> {
        self.own_assistant_rooms(person)
            .iter()
            .filter_map(|room| self.assistant_view(room))
            .find(|assistant| assistant.is_default)
    }

    /// The default assistant of `person` here for callers that must resolve an assistant without
    /// storing a default (e.g. double-press and Hey phone): their visible default first, else
    /// their first visible assistant, else a hidden stored default if no visible assistant exists.
    pub fn default_or_first_assistant_readonly(&self, person: &str) -> Option<AssistantView> {
        let own = self.own_assistant_rooms(person);
        let visible: Vec<_> = own
            .iter()
            .filter(|room| Self::is_visible_assistant_room(room))
            .filter_map(|room| self.assistant_view(room))
            .collect();
        if let Some(assistant) = visible.iter().find(|assistant| assistant.is_default) {
            return Some(assistant.clone());
        }
        if let Some(first) = visible.into_iter().next() {
            return Some(first);
        }
        self.default_assistant(person)
    }

    /// The newest time `person` cleared their default assistant on this machine, independent of
    /// whether any assistant Room still exists.
    pub fn assistant_default_cleared_at_ms(
        &self,
        person: &str,
    ) -> Result<Option<u64>, DaemonError> {
        self.owned
            .durable_state_store
            .assistant_default_cleared_at_ms(person)
    }

    /// The default of `person` for a home prompt: their visible default first; else their first
    /// visible assistant (promoted to stored default if none is stored, or used in place while a
    /// stored default is hidden); else a hidden stored default if no visible assistant exists;
    /// else `None` when they need a new one.
    pub async fn default_or_first_assistant(
        &self,
        person: &str,
        after_ms: Option<u64>,
    ) -> Result<Option<AssistantView>, DaemonError> {
        if let Some(after) = after_ms {
            validate_after_ms(after)?;
        }
        let own = self.own_assistant_rooms(person);
        let visible: Vec<_> = own
            .iter()
            .filter(|room| Self::is_visible_assistant_room(room))
            .filter_map(|room| self.assistant_view(room))
            .collect();
        let floor = self
            .assistant_default_cleared_at_ms(person)?
            .unwrap_or_default()
            .max(after_ms.unwrap_or_default());
        if let Some(assistant) = visible.iter().find(|assistant| assistant.is_default) {
            if floor > 0 && assistant.default_since_ms.unwrap_or_default() <= floor {
                self.set_default_assistant(person, &assistant.assistant_id, Some(floor))
                    .await?;
                return Ok(self.default_assistant(person));
            }
            return Ok(Some(assistant.clone()));
        }
        if let Some(mut first) = visible.into_iter().next() {
            if self.default_assistant(person).is_none() {
                self.set_default_assistant(person, &first.assistant_id, after_ms)
                    .await?;
                return Ok(self.default_assistant(person));
            }
            first.is_default = true;
            first.default_since_ms = Some(0);
            return Ok(Some(first));
        }
        Ok(self.default_assistant(person))
    }

    /// Only deleting the marked assistant needs a replacement. Zero (or one past an earlier clear
    /// on this machine) leaves every newer explicit choice on another machine ahead of this
    /// provisional mark.
    pub(crate) async fn mark_replacement_default(&self, person: &str) -> Result<(), DaemonError> {
        if let Some(first) = self.default_or_first_assistant_readonly(person) {
            if !first.is_default {
                let provisional = self
                    .assistant_default_cleared_at_ms(person)?
                    .map_or(0, |cleared| cleared.saturating_add(1));
                self.update_assistant(
                    &first.thread.session_id,
                    |assistant| assistant.default_since_ms = Some(provisional),
                    "assistant_default_changed",
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Makes `assistant_id` the default of `person` and clears their others here. It has to be one
    /// they can prompt; the defaults of other people stay. `after_ms` lets a slower clock stamp
    /// strictly past a newer clear or default decision seen on another machine.
    pub async fn set_default_assistant(
        &self,
        person: &str,
        assistant_id: &str,
        after_ms: Option<u64>,
    ) -> Result<AssistantsResult, DaemonError> {
        let room = self.assistant_room(assistant_id)?;
        if !self.acts_for_room_owner(&room, person) {
            return Err(refused("a default assistant is one of your own"));
        }
        if let Some(after) = after_ms {
            validate_after_ms(after)?;
        }
        let local_cleared = self
            .assistant_default_cleared_at_ms(person)?
            .unwrap_or_default();
        let floor = local_cleared.max(after_ms.unwrap_or_default());
        let now = crate::session::unix_epoch_ms().max(1);
        let stamp = if floor > 0 {
            now.max(floor.saturating_add(1))
        } else {
            now
        };
        for room in self.own_assistant_rooms(person) {
            let target = room
                .assistant()
                .is_some_and(|a| a.assistant_id == assistant_id);
            let since = target.then_some(stamp);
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

    /// Clears the person's default mark on this machine without promoting another assistant and
    /// durably records the clear timestamp for `person` independent of any assistant Room.
    ///
    /// When `sync_cleared_at_ms` is supplied (propagating a clear already decided on another
    /// machine when both machines are seen together), only local defaults at or before that time
    /// are cleared and the stored timestamp is never advanced past it by this machine's clock.
    pub async fn clear_default_assistant(
        &self,
        person: &str,
        assistant_id: Option<&str>,
        after_ms: Option<u64>,
        sync_cleared_at_ms: Option<u64>,
    ) -> Result<AssistantsResult, DaemonError> {
        if let Some(id) = assistant_id {
            let room = self.assistant_room(id)?;
            if !self.acts_for_room_owner(&room, person) {
                return Err(refused("a default assistant is one of your own"));
            }
        }
        let prev_cleared = self
            .assistant_default_cleared_at_ms(person)?
            .unwrap_or_default();
        let mut changed = false;
        let stored_cleared_at_ms = if let Some(synced) = sync_cleared_at_ms {
            if synced == 0 || i64::try_from(synced).is_err() {
                return Err(refused(
                    "a synced default clear requires a positive supported timestamp",
                ));
            }
            for room in self.own_assistant_rooms(person) {
                if room
                    .assistant()
                    .and_then(|assistant| assistant.default_since_ms)
                    .is_some_and(|since| since <= synced)
                {
                    self.update_assistant(
                        room.id(),
                        |assistant| assistant.default_since_ms = None,
                        "assistant_default_cleared",
                    )
                    .await?;
                    changed = true;
                }
            }
            self.owned
                .durable_state_store
                .record_assistant_default_cleared_at_ms(person, synced)?
        } else {
            if let Some(after) = after_ms {
                validate_after_ms(after)?;
            }
            let own_rooms = self.own_assistant_rooms(person);
            let local_max_default = own_rooms
                .iter()
                .filter_map(|room| room.assistant().and_then(|a| a.default_since_ms))
                .max()
                .unwrap_or_default();
            let floor = local_max_default
                .max(prev_cleared)
                .max(after_ms.unwrap_or_default());
            let now = crate::session::unix_epoch_ms().max(1);
            let cleared_at = if floor > 0 {
                now.max(floor.saturating_add(1))
            } else {
                now
            };
            for room in own_rooms {
                if room
                    .assistant()
                    .and_then(|assistant| assistant.default_since_ms)
                    .is_some()
                {
                    self.update_assistant(
                        room.id(),
                        |assistant| assistant.default_since_ms = None,
                        "assistant_default_cleared",
                    )
                    .await?;
                    changed = true;
                }
            }
            self.owned
                .durable_state_store
                .record_assistant_default_cleared_at_ms(person, cleared_at)?
        };
        if changed || stored_cleared_at_ms != prev_cleared {
            self.owned.runtime_projection_changes.record_change();
        }
        let assistant = match assistant_id {
            Some(id) => {
                let room = self.assistant_room(id)?;
                Some(
                    self.assistant_view(&room)
                        .ok_or_else(|| refused("the assistant has no thread"))?,
                )
            }
            None => None,
        };
        Ok(AssistantsResult::DefaultCleared {
            assistant,
            default_cleared_at_ms: stored_cleared_at_ms,
        })
    }

    pub async fn rename_assistant(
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
    pub fn remove_assistant_folder(&self, assistant_id: &str) -> Result<(), DaemonError> {
        let folder = self.assistant_folder(assistant_id);
        match std::fs::remove_dir_all(&folder) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => {
                tracing::warn!(%error, folder = %folder.display(), "could not remove a deleted assistant's folder");
                Err(refused(format!(
                    "assistant deleted from active state, but its folder {} remains on disk; delete it again once the issue clears: {error}",
                    folder.display()
                )))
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
    pub fn maybe_prewarm_assistant_session(&self, session_id: &str) {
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
    pub fn spawn_assistant_provider_prewarm(&self, session_id: &str, agent_id: &str) {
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
        if !session.is_assistant_agent(&agent)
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
        if let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| {
                matches!(
                    run.state(),
                    crate::provider::ProviderRunState::Starting
                        | crate::provider::ProviderRunState::Running
                ) && !super::agent_settings_change::run_profile_is_stale_for_agent(run, &agent)
            })
        {
            if run.state() == crate::provider::ProviderRunState::Running {
                self.maybe_spawn_claude_context_warmup(run.id());
            }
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

    fn maybe_spawn_claude_context_warmup(&self, run_id: &str) {
        let now_ms = crate::session::unix_epoch_ms();
        let Some(spec) = self.owned.provider_store.prepare_claude_context_warmup(
            run_id,
            now_ms,
            crate::provider::claude_runtime::CLAUDE_CONTEXT_WARMUP_IDLE_THRESHOLD_MS,
        ) else {
            return;
        };
        tokio::spawn(async move {
            let _ = crate::provider::claude_runtime::run_claude_context_warmup(
                spec,
                crate::provider::claude_runtime::CLAUDE_CONTEXT_WARMUP_TIMEOUT,
            )
            .await;
        });
    }

    async fn run_assistant_provider_prewarm(&self, session_id: &str, agent_id: &str) {
        const MAX_PROFILE_REBUILDS: usize = 3;
        let mut started_launch = None;
        for _ in 0..=MAX_PROFILE_REBUILDS {
            let Some((request, prepared_profile)) =
                self.build_assistant_prewarm_launch_request(session_id, agent_id)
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
            #[cfg(any(test, feature = "test-support"))]
            pause_assistant_prewarm_after_prep(session_id, agent_id).await;
            let start_outcome = self
                .with_app_side_effect(|app| {
                    self.start_assistant_prewarm_run(
                        app,
                        session_id,
                        agent_id,
                        &prepared_profile,
                        launch_request,
                    )
                })
                .await;
            match start_outcome {
                Ok(StartAssistantPrewarmOutcome::Started(started, delay_ms)) => {
                    started_launch = Some((started, delay_ms));
                    break;
                }
                Ok(StartAssistantPrewarmOutcome::StaleProfile) => {
                    crate::logging::debug_with_fields(
                        "daemon.provider",
                        "rebuilding assistant provider pre-warm after profile changed during prep",
                        serde_json::json!({
                            "session_id": session_id,
                            "agent_id": agent_id,
                        }),
                    );
                    continue;
                }
                Ok(StartAssistantPrewarmOutcome::Skipped) => return,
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
            }
        }
        let Some((started, runtime_init_delay_ms)) = started_launch else {
            return;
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

    fn assistant_prewarm_profile(
        &self,
        session: &RuntimeSession,
        agent: &crate::agent::AgentInstance,
    ) -> AssistantPrewarmProfile {
        let effective_config = self.owned.agent_store.effective_execution_config(
            session,
            agent,
            &self.owned.session_store,
        );
        let directory = agent
            .worktree_id()
            .unwrap_or_else(|| session.worktree_id())
            .to_owned();
        AssistantPrewarmProfile {
            provider: crate::provider::provider_id_for_launch(agent.provider()).to_owned(),
            account_profile: agent.provider_account_profile().to_owned(),
            model: agent.model().map(str::to_owned),
            effort: agent.effort().map(str::to_owned),
            service_tier: agent.service_tier().map(str::to_owned),
            execution_mode: effective_config.mode,
            permission_level: effective_config.permission_level,
            working_directory: directory,
            resume_state: agent.provider_resume_state().for_launch(),
        }
    }

    fn build_assistant_prewarm_launch_request(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<(
        crate::provider::LaunchProviderRequest,
        AssistantPrewarmProfile,
    )> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return None;
        }
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        if !session.is_assistant_agent(&agent)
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
        let profile = self.assistant_prewarm_profile(&session, &agent);
        let adapter_key = crate::provider::adapter_key_for_provider(&profile.provider);
        let request = crate::provider::LaunchProviderRequest::new(
            session_id,
            adapter_key,
            profile.provider.clone(),
            profile.account_profile.clone(),
            profile.model.as_deref().unwrap_or("default"),
        )
        .with_assistant()
        .with_agent_id(agent.id().to_owned())
        .with_variant(profile.effort.clone())
        .with_service_tier(profile.service_tier.clone())
        .with_execution_mode(profile.execution_mode)
        .with_permission_level(profile.permission_level)
        .with_workspace_live_sync_mode(
            crate::provider::provider_workspace_live_sync_mode_for_session(
                &profile.provider,
                &config,
                Some(&session),
            ),
        )
        .with_working_directory(PathBuf::from(&profile.working_directory))
        .with_resume_state(profile.resume_state.clone());
        Some((request, profile))
    }

    fn start_assistant_prewarm_run(
        &self,
        app: &mut DaemonApp,
        session_id: &str,
        agent_id: &str,
        prepared_profile: &AssistantPrewarmProfile,
        launch_request: crate::provider::LaunchProviderRequest,
    ) -> Result<StartAssistantPrewarmOutcome, DaemonError> {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return Ok(StartAssistantPrewarmOutcome::Skipped);
        };
        if session.assistant().is_none() || session.status() == crate::session::SessionStatus::Ended
        {
            return Ok(StartAssistantPrewarmOutcome::Skipped);
        }
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return Ok(StartAssistantPrewarmOutcome::Skipped);
        };
        if !session.is_assistant_agent(&agent)
            || agent.hidden()
            || agent.archived()
            || agent.remote_execution().is_some()
        {
            return Ok(StartAssistantPrewarmOutcome::Skipped);
        }
        if self
            .owned
            .prompt_state_owner
            .has_any_active_prompt(&session)
        {
            return Ok(StartAssistantPrewarmOutcome::Skipped);
        }
        if self.assistant_prewarm_profile(&session, &agent) != *prepared_profile {
            return Ok(StartAssistantPrewarmOutcome::StaleProfile);
        }
        if let Some(existing) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        {
            match existing.state() {
                crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running => {
                    return Ok(StartAssistantPrewarmOutcome::Skipped);
                }
                crate::provider::ProviderRunState::Parked => {
                    let resumed = self
                        .owned
                        .provider_store
                        .resume_run_detached(existing.id())?;
                    self.owned.provider_run_projection.update(resumed);
                    return Ok(StartAssistantPrewarmOutcome::Skipped);
                }
                crate::provider::ProviderRunState::Ended => {}
            }
        }
        let config = self.owned.config_projection.snapshot();
        let started = self.owned.start_provider_launch(launch_request)?;
        let run = started.run.clone();
        // Close the sub-microsecond window where a concurrent profile/config update ran before
        // the new Starting run existed in provider_store to be marked stale.
        let profile_changed_during_insert = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .zip(self.owned.agent_store.get_agent(agent_id).ok())
            .is_some_and(|(latest_session, latest_agent)| {
                self.assistant_prewarm_profile(&latest_session, &latest_agent) != *prepared_profile
            });
        if profile_changed_during_insert {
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
            return Ok(StartAssistantPrewarmOutcome::StaleProfile);
        }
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
        Ok(StartAssistantPrewarmOutcome::Started(
            started,
            config.provider_runtime_init_delay_ms,
        ))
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct AssistantPrewarmProfile {
    provider: String,
    account_profile: String,
    model: Option<String>,
    effort: Option<String>,
    service_tier: Option<String>,
    execution_mode: crate::provider::AgentExecutionMode,
    permission_level: crate::provider::AgentPermissionLevel,
    working_directory: String,
    resume_state: crate::provider::ProviderResumeState,
}

#[allow(clippy::large_enum_variant)]
enum StartAssistantPrewarmOutcome {
    Started(crate::app::StartedProviderLaunch, u64),
    StaleProfile,
    Skipped,
}

#[cfg(any(test, feature = "test-support"))]
type PrewarmPrepPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(any(test, feature = "test-support"))]
static PREWARM_PREP_PAUSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), PrewarmPrepPause>>,
> = std::sync::LazyLock::new(Default::default);

/// Test hook: pauses the next background pre-warm for `(session_id, agent_id)` right after
/// credential preparation and before launching, returning `(entered_rx, release_tx)`.
#[cfg(any(test, feature = "test-support"))]
pub fn arm_assistant_prewarm_prep_pause_for_test(
    session_id: &str,
    agent_id: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    PREWARM_PREP_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            (session_id.to_owned(), agent_id.to_owned()),
            (entered_tx, release_rx),
        );
    (entered_rx, release_tx)
}

#[cfg(any(test, feature = "test-support"))]
async fn pause_assistant_prewarm_after_prep(session_id: &str, agent_id: &str) {
    let pause = PREWARM_PREP_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&(session_id.to_owned(), agent_id.to_owned()));
    if let Some((entered_tx, release_rx)) = pause {
        let _ = entered_tx.send(());
        let _ = release_rx.await;
    }
}
