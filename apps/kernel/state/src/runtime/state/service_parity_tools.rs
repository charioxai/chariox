// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Service parity room commands (Rows 1139–1141): `files`, `notifications` and `machines`, found through
//! chariox.commands.docs/search and run with chariox.room.run_command, never listed as tools. Each runs the
//! same kernel request the person's UI button uses.
use super::*;
use crate::local::{FileTransferConflict, ManagedContextTransferTicket};
use crate::managed_context::owner_managed::OwnerManagedTransfer;
use crate::session::AgentTriggerBusyPolicy;

pub const FILES: &str = "files";
pub const NOTIFICATIONS: &str = "notifications";
pub const MACHINES: &str = "machines";

/// The service command family a command starts with: the person's own buttons, run by one executor.
pub fn service_family(first: &str) -> Option<&'static str> {
    Some(match first.to_ascii_lowercase().as_str() {
        "archived-rooms" => super::archived_rooms_tools::ARCHIVED_ROOMS,
        "files" => FILES,
        "notifications" => NOTIFICATIONS,
        "machines" => MACHINES,
        "voice" => super::voice_slices_tools::VOICE,
        "slices" => super::voice_slices_tools::SLICES,
        _ => return None,
    })
}

/// Phone-surface `notifications` shorthands (`notifications`, `notifications list|status|read`,
/// positional `<card_id>`, or `kernel` JSON routing) belong to `phone_surfaces::command_request`
/// (Row 1370), while `service_parity_tools` keeps `list_inbox`, subscription commands, and JSON
/// `{card_ids}` / `{agent_id}` / `machine` forms (Row 1140).
fn is_phone_surface_notifications_form(command: &str) -> bool {
    let (first, rest) = first_word(command);
    if !first.eq_ignore_ascii_case(NOTIFICATIONS) {
        return false;
    }
    let (action, args) = first_word(rest);
    if action.is_empty() || matches!(action, "list" | "status" | "read") {
        return true;
    }
    if matches!(action, "mark_read" | "dismiss" | "snooze" | "mute") {
        let trimmed = args.trim();
        if !trimmed.is_empty()
            && ((!trimmed.starts_with('{') && !trimmed.starts_with("'{"))
                || trimmed.contains("\"kernel\""))
        {
            return true;
        }
    }
    false
}

/// A service command's family and action as command tokens, read from the raw line: its JSON
/// arguments are free text (an apostrophe in a reply or a file name), so they are not tokenized.
pub fn service_command_tokens(command: &str) -> Option<Vec<String>> {
    if is_phone_surface_notifications_form(command) {
        return None;
    }
    let (first, rest) = first_word(command);
    service_family(first)?;
    let (action, _) = first_word(rest);
    Some(
        [first, action]
            .into_iter()
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// `<family> <action> [<args-json>]` as the executor's arguments: the JSON object plus `action`.
/// The JSON is the rest of the line, optionally wrapped in one pair of single quotes.
/// `None` when the command is not a service command.
pub fn service_command(
    command: &str,
) -> Option<Result<(&'static str, serde_json::Value), DaemonError>> {
    if is_phone_surface_notifications_form(command) {
        return None;
    }
    let (first, rest) = first_word(command);
    let family = service_family(first)?;
    let (action, json) = first_word(rest);
    let usage = || DaemonError::LocalTransport {
        operation: family,
        message: format!(
            "usage: {family} <action> ['<args-json>']; chariox.commands.docs {family} lists them"
        ),
    };
    let json = json.trim();
    let json = json
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .unwrap_or(json);
    let arguments = if action.is_empty() {
        Err(usage())
    } else if json.is_empty() {
        Ok(serde_json::Map::new())
    } else {
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(json).map_err(|error| {
            DaemonError::LocalTransport {
                operation: family,
                message: format!("the arguments must be one JSON object: {error}"),
            }
        })
    };
    Some(arguments.and_then(|mut object| {
        if object.contains_key("action") {
            return Err(usage());
        }
        object.insert(
            "action".into(),
            serde_json::Value::String(action.to_owned()),
        );
        Ok((family, serde_json::Value::Object(object)))
    }))
}

fn first_word(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    match line.find(char::is_whitespace) {
        Some(end) => (&line[..end], &line[end..]),
        None => (line, ""),
    }
}

// One argument shape per action: a field that belongs to another action is refused, so a
// mistyped command never runs a broader one (row 1139 review, P1/P2).

/// `files <action>`.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FilesCommand {
    Mkdir {
        path: String,
        #[serde(default)]
        machine: Option<String>,
    },
    Move {
        source: String,
        destination_folder: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        conflict: FileTransferConflict,
        #[serde(default)]
        source_machine: Option<String>,
        #[serde(default)]
        destination_machine: Option<String>,
        #[serde(default)]
        wait_seconds: Option<u64>,
    },
    EmptyTrash(TrashSelection),
    SyncCreate {
        path: String,
        machines: Vec<crate::local::FolderSyncMachineTarget>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        ignore_patterns: Vec<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    SyncList {
        #[serde(default)]
        machine: Option<String>,
    },
    SyncStatus(FolderSyncArgs),
    SyncPause(FolderSyncArgs),
    SyncResume(FolderSyncArgs),
    SyncRemove(FolderSyncArgs),
    PathInUse {
        path: String,
    },
}

/// One folder sync, on this machine or another of the owner's.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderSyncArgs {
    pub sync_id: String,
    #[serde(default)]
    pub machine: Option<String>,
}

/// What `files empty_trash` removes: named Trash entries, or the whole Trash only with
/// `all: true`; the handler requires exactly one of the two.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrashSelection {
    #[serde(default)]
    pub trash_paths: Option<Vec<String>>,
    #[serde(default)]
    pub all: bool,
}

/// `notifications <action>`.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum NotificationsCommand {
    /// Every machine's cards as the Notification Center lists them (row 1247), or one machine's.
    ListInbox {
        #[serde(default)]
        machine: Option<String>,
        #[serde(default)]
        origin: Option<crate::local::PersonInboxCardOriginKind>,
        #[serde(default)]
        app_id: Option<String>,
        #[serde(default)]
        section: Option<crate::local::InboxSection>,
        #[serde(default)]
        unread: bool,
        #[serde(default)]
        snoozed: bool,
    },
    /// One card in full, with the actions it takes.
    Show(CardsArgs),
    /// One of a card's listed actions: an answer, or read, unread or dismiss.
    Act {
        card_ids: Vec<String>,
        choice: String,
        #[serde(default)]
        reply: Option<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    /// Dismiss one group's notices; a card that waits for an answer stays.
    ClearGroup {
        group: String,
        #[serde(default)]
        machine: Option<String>,
    },
    MarkRead(CardsArgs),
    MarkUnread(CardsArgs),
    Dismiss(CardsArgs),
    Snooze {
        card_ids: Vec<String>,
        #[serde(default)]
        until_ms: Option<u64>,
        #[serde(default)]
        machine: Option<String>,
    },
    /// An agent of the caller's own Room; the Room is never an argument.
    Mute {
        agent_id: String,
    },
    Unmute {
        agent_id: String,
    },
    ListSubscriptions {
        #[serde(default)]
        machine: Option<String>,
    },
    SetMode {
        subscription_id: String,
        mode: AgentTriggerBusyPolicy,
        #[serde(default)]
        machine: Option<String>,
    },
    Pause(SubscriptionArgs),
    Resume(SubscriptionArgs),
    Test(SubscriptionArgs),
    Trace(SubscriptionArgs),
    Remove(SubscriptionArgs),
    SetSubscriber {
        subscription_id: String,
        agent_id: String,
        #[serde(default)]
        machine: Option<String>,
    },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardsArgs {
    pub card_ids: Vec<String>,
    #[serde(default)]
    pub machine: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionArgs {
    pub subscription_id: String,
    #[serde(default)]
    pub machine: Option<String>,
}

/// `machines <action>`.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MachinesCommand {
    ListProcesses {
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    StopProcesses {
        session_id: String,
        #[serde(default)]
        process_id: Option<String>,
        #[serde(default)]
        agent_id: Option<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    StartProcessNow(ProcessArgs),
    RunProcessRemotely {
        session_id: String,
        process_id: String,
        #[serde(default)]
        destination_machine: Option<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    /// Every provider process of the owner, or one provider's: nothing narrower exists.
    TeardownProviders {
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        machine: Option<String>,
    },
    /// The destination is inside `ticket` or `owner_managed`.
    CopyContext {
        #[serde(default)]
        ticket: Option<Box<ManagedContextTransferTicket>>,
        #[serde(default)]
        owner_managed: Option<Box<OwnerManagedTransfer>>,
        #[serde(default)]
        launch_id: Option<String>,
        #[serde(default)]
        machine: Option<String>,
    },
    CopyContextStatus {
        context_id: String,
        #[serde(default)]
        machine: Option<String>,
    },
    CopyContextTarget {
        context_id: String,
        plan_digest: String,
        #[serde(default)]
        machine: Option<String>,
    },
    ListRemote {
        #[serde(default)]
        machine: Option<String>,
    },
    Forget {
        machine_ref: String,
        #[serde(default)]
        machine: Option<String>,
    },
    /// A machine forgotten on this kernel (or `machine`), named by its id or a unique name.
    UndoForget {
        machine_ref: String,
        #[serde(default)]
        machine: Option<String>,
    },
    ForgetGateway {
        name: String,
        #[serde(default)]
        machine: Option<String>,
    },
    Identity,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessArgs {
    pub session_id: String,
    pub process_id: String,
    #[serde(default)]
    pub machine: Option<String>,
}

impl KernelRuntimeState {
    pub fn remember_forgotten_remote_machine(
        &self,
        entry: crate::config::PersistedMachineRegistration,
    ) {
        self.owned
            .forgotten_remote_machines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(entry.machine_id.clone(), entry);
    }

    pub fn take_forgotten_remote_machine(
        &self,
        machine_ref: &str,
    ) -> Option<crate::config::PersistedMachineRegistration> {
        self.take_forgotten_remote_machine_strict(machine_ref).ok()
    }

    /// Atomically resolves and removes a forgotten remote machine by id or unambiguous display
    /// name (checking in-memory state first, then the 24-hour persisted Undo list on disk);
    /// refuses unknown or ambiguous names without disturbing any entry.
    pub fn take_forgotten_remote_machine_strict(
        &self,
        machine_ref: &str,
    ) -> Result<crate::config::PersistedMachineRegistration, String> {
        let mut map = self
            .owned
            .forgotten_remote_machines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match forgotten_key(&map, machine_ref) {
            Ok(key) => {
                let entry = map.remove(&key).ok_or_else(|| {
                    format!(
                        "no machine named `{}` was forgotten on this kernel",
                        machine_ref.trim()
                    )
                })?;
                drop(map);
                let _ =
                    crate::config::DaemonConfig::drop_forgotten_remote_machine(&entry.machine_id);
                Ok(entry)
            }
            Err(message) if message.contains("forgotten machines are named") => Err(message),
            Err(_) => {
                drop(map);
                crate::config::DaemonConfig::take_forgotten_remote_machine_strict(
                    machine_ref,
                    crate::session::unix_epoch_ms(),
                )
            }
        }
    }

    /// The id of the machine `machine_ref` names among those forgotten on this kernel: its id, or
    /// a display name no other forgotten machine shares.
    #[cfg(any(test, feature = "test-support"))]
    pub fn forgotten_remote_machine_id(&self, machine_ref: &str) -> Result<String, String> {
        let map = self
            .owned
            .forgotten_remote_machines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        forgotten_key(&map, machine_ref)
    }

    pub fn scrub_parity_error(&self, room: &str, error: DaemonError) -> DaemonError {
        self.owned
            .room_secret_observations
            .scrub_runtime_error(room, error)
    }

    pub fn scrub_parity_result(
        &self,
        room: &str,
        result: crate::transport::runtime_tools::RuntimeToolResult,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        self.owned
            .room_secret_observations
            .scrub_runtime_result(room, result)
    }
}

fn forgotten_key(
    forgotten: &BTreeMap<String, crate::config::PersistedMachineRegistration>,
    machine_ref: &str,
) -> Result<String, String> {
    let needle = machine_ref.trim();
    if forgotten.contains_key(needle) {
        return Ok(needle.to_owned());
    }
    let named: Vec<&String> = forgotten
        .iter()
        .filter(|(_, entry)| entry.display_name.as_deref() == Some(needle))
        .map(|(id, _)| id)
        .collect();
    match named.as_slice() {
        [id] => Ok((*id).clone()),
        [] => Err(format!(
            "no machine named `{needle}` was forgotten on this kernel"
        )),
        ids => Err(format!(
            "{} forgotten machines are named `{needle}`; name one by its id: {}",
            ids.len(),
            ids.iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}
