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

    fn assistant_room(&self, assistant_id: &str) -> Result<RuntimeSession, DaemonError> {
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
            .filter_map(|room| self.assistant_view(room))
            .collect()
    }

    /// This machine's default assistant, if it has one.
    pub(crate) fn default_assistant(&self) -> Option<AssistantView> {
        self.list_assistants()
            .into_iter()
            .find(|assistant| assistant.is_default)
    }

    /// An assistant may not change its own standing: the person deletes it or moves the default.
    fn check_not_itself(
        &self,
        command: &KernelCommand,
        room: &RuntimeSession,
    ) -> Result<(), DaemonError> {
        let caller = self.reach_for_id(&command.caller.caller_id);
        if caller.is_some_and(|caller| {
            room.agents()
                .iter()
                .any(|agent| agent.id() == caller.agent_id)
        }) {
            return Err(refused(
                "an assistant does not delete or re-default itself; ask the person",
            ));
        }
        Ok(())
    }

    /// Makes `assistant_id` this machine's default and clears the others here.
    pub(crate) async fn set_default_assistant(
        &self,
        command: &KernelCommand,
        assistant_id: &str,
    ) -> Result<AssistantsResult, DaemonError> {
        let room = self.assistant_room(assistant_id)?;
        self.check_not_itself(command, &room)?;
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

    /// The Room that hosts the thread of `assistant_id`, checked for deletion by `command`.
    pub(crate) fn assistant_room_to_delete(
        &self,
        command: &KernelCommand,
        assistant_id: &str,
    ) -> Result<RuntimeSession, DaemonError> {
        let room = self.assistant_room(assistant_id)?;
        self.check_not_itself(command, &room)?;
        Ok(room)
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
}
