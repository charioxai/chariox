//! Service parity room commands (Rows 1139–1141): `files`, `notifications` and `machines`, found through
//! chariox.commands.docs/search and run with chariox.room.run_command, never listed as tools. Each runs the
//! same kernel request the person's UI button uses.
use super::*;
use crate::local::{FileTransferConflict, ManagedContextTransferTicket};
use crate::managed_context::owner_managed::OwnerManagedTransfer;
use crate::session::AgentTriggerBusyPolicy;

pub(crate) const FILES: &str = "files";
pub(crate) const NOTIFICATIONS: &str = "notifications";
pub(crate) const MACHINES: &str = "machines";

/// The service command family a command starts with: the person's own buttons, run by one executor.
pub(crate) fn service_family(first: &str) -> Option<&'static str> {
    Some(match first {
        "files" => FILES,
        "notifications" => NOTIFICATIONS,
        "machines" => MACHINES,
        _ => return None,
    })
}

/// `<family> <action> [<args-json>]` as the executor's arguments: the JSON object plus `action`.
/// `None` when the command is not a service command.
pub(crate) fn service_command(
    tokens: &[String],
) -> Option<Result<(&'static str, serde_json::Value), DaemonError>> {
    let family = service_family(tokens.first()?)?;
    let usage = || DaemonError::LocalTransport {
        operation: family,
        message: format!(
            "usage: {family} <action> ['<args-json>']; chariox.commands.docs {family} lists them"
        ),
    };
    let arguments = match tokens {
        [_, action] => Ok((action, serde_json::Map::new())),
        [_, action, json] => {
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(json)
                .map(|object| (action, object))
                .map_err(|error| DaemonError::LocalTransport {
                    operation: family,
                    message: format!("the arguments must be one JSON object: {error}"),
                })
        }
        _ => Err(usage()),
    };
    Some(arguments.and_then(|(action, mut object)| {
        if object.contains_key("action") {
            return Err(usage());
        }
        object.insert("action".into(), serde_json::Value::String(action.clone()));
        Ok((family, serde_json::Value::Object(object)))
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FilesManageAction {
    Mkdir,
    Move,
    EmptyTrash,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FilesManageArgs {
    pub action: FilesManageAction,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub source_machine: Option<String>,
    #[serde(default)]
    pub destination_folder: Option<String>,
    #[serde(default)]
    pub destination_machine: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub conflict: FileTransferConflict,
    #[serde(default)]
    pub trash_paths: Option<Vec<String>>,
    #[serde(default)]
    pub wait_seconds: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NotificationsAction {
    ListInbox,
    Show,
    Act,
    ClearGroup,
    MarkRead,
    MarkUnread,
    Snooze,
    Dismiss,
    Mute,
    Unmute,
    ListSubscriptions,
    SetMode,
    Pause,
    Resume,
    SetSubscriber,
    Test,
    Trace,
    Remove,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotificationsArgs {
    pub action: NotificationsAction,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub origin: Option<crate::local::PersonInboxCardOriginKind>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub section: Option<crate::local::InboxSection>,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub snoozed: bool,
    #[serde(default)]
    pub choice: Option<String>,
    #[serde(default)]
    pub reply: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub card_ids: Option<Vec<String>>,
    #[serde(default)]
    pub until_ms: Option<u64>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub subscription_id: Option<String>,
    #[serde(default)]
    pub mode: Option<AgentTriggerBusyPolicy>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MachinesManageAction {
    ListProcesses,
    StopProcesses,
    StartProcessNow,
    RunProcessRemotely,
    TeardownProviders,
    CopyContext,
    CopyContextStatus,
    CopyContextTarget,
    ListRemote,
    Forget,
    UndoForget,
    ForgetGateway,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MachinesManageArgs {
    pub action: MachinesManageAction,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub process_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub destination_machine: Option<String>,
    #[serde(default)]
    pub ticket: Option<ManagedContextTransferTicket>,
    #[serde(default)]
    pub owner_managed: Option<OwnerManagedTransfer>,
    #[serde(default)]
    pub launch_id: Option<String>,
    #[serde(default)]
    pub context_id: Option<String>,
    #[serde(default)]
    pub plan_digest: Option<String>,
    #[serde(default)]
    pub machine_ref: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

impl KernelRuntimeState {
    pub(crate) fn remember_forgotten_remote_machine(
        &self,
        entry: crate::config::PersistedMachineRegistration,
    ) {
        self.owned
            .forgotten_remote_machines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(entry.machine_id.clone(), entry);
    }

    pub(crate) fn take_forgotten_remote_machine(
        &self,
        machine_ref: &str,
    ) -> Option<crate::config::PersistedMachineRegistration> {
        let needle = machine_ref.trim();
        let mut map = self
            .owned
            .forgotten_remote_machines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.remove(needle) {
            return Some(entry);
        }
        let key = map
            .iter()
            .find(|(_, entry)| entry.display_name.as_deref() == Some(needle))
            .map(|(key, _)| key.clone())?;
        map.remove(&key)
    }

    pub(crate) fn owned_session_for_parity(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.owned.session_store.get_session(session_id)
    }

    pub(crate) fn active_prompt_is_completion_check(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> bool {
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent(session, agent_id)
            .is_some_and(|p| p.prompt_origin() == crate::session::PromptOrigin::CompletionCheck)
    }

    pub(crate) fn scrub_parity_error(&self, room: &str, error: DaemonError) -> DaemonError {
        self.owned
            .room_secret_observations
            .scrub_runtime_error(room, error)
    }

    pub(crate) fn scrub_parity_result(
        &self,
        room: &str,
        result: crate::transport::runtime_tools::RuntimeToolResult,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.owned
            .room_secret_observations
            .scrub_runtime_result(room, result)
    }
}
