//! Service parity runtime tools (Rows 1139–1141): deferred tools for Files (`mkdir`/`move`/`empty_trash`),
//! Notifications (`inbox` + `subscriptions`), and Machines (`processes`/`context_copy`/`forget`).
//! Each tool executes the same kernel request the person's UI button uses.
use super::*;
use crate::local::{FileTransferConflict, ManagedContextTransferTicket};
use crate::managed_context::owner_managed::OwnerManagedTransfer;
use crate::session::AgentTriggerBusyPolicy;
use crate::transport::runtime_tools::RuntimeToolSpec;
use serde_json::json;

pub(crate) const FILES_MANAGE: &str = "chariox.files.manage";
pub(crate) const NOTIFICATIONS: &str = "chariox.notifications";
pub(crate) const MACHINES_MANAGE: &str = "chariox.machines.manage";

pub(crate) fn canonical_service_parity_tool(name: &str) -> Option<&'static str> {
    let bare = name.strip_prefix("mcp__chariox__").unwrap_or(name);
    let dotted = bare.replace('_', ".");
    match dotted.as_str() {
        "chariox.files.manage" => Some(FILES_MANAGE),
        "chariox.notifications" => Some(NOTIFICATIONS),
        "chariox.machines.manage" => Some(MACHINES_MANAGE),
        _ => None,
    }
}

pub(crate) fn service_parity_tool_specs() -> Vec<RuntimeToolSpec> {
    let s = json!({"type":"string"});
    vec![
        RuntimeToolSpec {
            name: FILES_MANAGE.into(),
            description: "Create a folder (`mkdir`), rename/move with conflict choice (`move`: fail/replace/keep_both/skip), or empty Trash (`empty_trash`).".into(),
            input_schema: json!({
                "type":"object",
                "required":["action"],
                "properties":{
                    "action":{"type":"string","enum":["mkdir","move","empty_trash"]},
                    "machine": s,
                    "path": s,
                    "source": s,
                    "source_machine": s,
                    "destination_folder": s,
                    "destination_machine": s,
                    "name": s,
                    "conflict":{"type":"string","enum":["fail","replace","keep_both","skip"]},
                    "trash_paths":{"type":"array","items":{"type":"string"}},
                    "wait_seconds":{"type":"integer"}
                },
                "additionalProperties":false
            }),
        },
        RuntimeToolSpec {
            name: NOTIFICATIONS.into(),
            description: "The person's Notification Center (Inbox) on every machine they own, as they see it: `list_inbox` (filters origin, app_id, section, unread; `machine` for one machine), `show` one card in full with its actions, `act` on it (an answer such as Approve, or read/unread/dismiss), `clear_group` (a group as listed), mark_read/mark_unread/snooze/dismiss card_ids, mute/unmute an agent, or manage subscriptions and delivery mode (queue/steer).".into(),
            input_schema: json!({
                "type":"object",
                "required":["action"],
                "properties":{
                    "action":{"type":"string","enum":["list_inbox","show","act","clear_group","mark_read","mark_unread","snooze","dismiss","mute","unmute","list_subscriptions","set_mode","pause","resume","set_subscriber","test","trace","remove"]},
                    "machine": s,
                    "origin":{"type":"string","enum":["room_agent","assistant","app","chariox"]},
                    "app_id": s,
                    "section":{"type":"string","enum":["needs_you","apps","information"]},
                    "unread":{"type":"boolean","description":"Only what waits for the person: needs-you cards and unread notices."},
                    "card_id": s,
                    "choice":{"type":"string","description":"For act: one of the card's actions (a choice id or label such as Approve, or read, unread, dismiss)."},
                    "reply":{"type":"string","description":"For act: a typed answer, when the card takes one."},
                    "group":{"type":"string","description":"For clear_group: the group exactly as list_inbox names it."},
                    "card_ids":{"type":"array","items":{"type":"string"}},
                    "until_ms":{"type":["integer","null"]},
                    "session_id": s,
                    "agent_id": s,
                    "subscription_id": s,
                    "mode":{"type":"string","enum":["queue","steer"]}
                },
                "additionalProperties":false
            }),
        },
        RuntimeToolSpec {
            name: MACHINES_MANAGE.into(),
            description: "List/stop/offload machine processes, start/inspect context copy (Vault-locked refusals kept), or list/forget/undo-forget offline machines.".into(),
            input_schema: json!({
                "type":"object",
                "required":["action"],
                "properties":{
                    "action":{"type":"string","enum":["list_processes","stop_processes","start_process_now","run_process_remotely","teardown_providers","copy_context","copy_context_status","copy_context_target","list_remote","forget","undo_forget","forget_gateway"]},
                    "machine": s,
                    "session_id": s,
                    "process_id": s,
                    "agent_id": s,
                    "provider": s,
                    "force":{"type":"boolean"},
                    "destination_machine": s,
                    "ticket":{"type":"object"},
                    "owner_managed":{"type":"object"},
                    "launch_id": s,
                    "context_id": s,
                    "plan_digest": s,
                    "machine_ref": s,
                    "name": s
                },
                "additionalProperties":false
            }),
        },
    ]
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
    pub card_id: Option<String>,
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
