//! Row 1473: what the person decided, once, about an App prompting one of their agents. "Always"
//! lets the App's prompts to that agent through without asking; "Deny" refuses them. "Allow once"
//! keeps nothing. The person makes and ends these; never an App or an agent. They end with the
//! installation's active release.
//!
//! Beside them: the prompts an App sent under its own key. An App that stops before it records an
//! answer sends the same prompt again; the kernel then answers with the first one. And the prompts
//! still waiting on the person's card, so a restart asks again instead of losing them.
use super::{DurableKernelStateStore, DurableWriterRequest};
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::mpsc;

/// Kept answers per installation.
const MAX_KEPT: i64 = 200;
/// Keyed prompts remembered per installation, newest first.
const MAX_SENT: i64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentPromptDecision {
    Always,
    Deny,
}

impl AgentPromptDecision {
    fn word(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        match word {
            "always" => Some(Self::Always),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentPromptPermission {
    pub(crate) agent_id: String,
    pub(crate) decision: AgentPromptDecision,
    pub(crate) decided_at_ms: u64,
    /// Set for an agent on another machine of the person.
    pub(crate) remote: Option<RemoteAgent>,
}

/// An agent on another machine: its kernel, and the name the person chose it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteAgent {
    pub(crate) kernel_id: String,
    pub(crate) label: String,
}

pub(crate) enum AgentPermissionCommand {
    Keep {
        owner: String,
        installation: String,
        permission: AgentPromptPermission,
    },
    Revoke {
        owner: String,
        installation: String,
        agent_id: String,
    },
    Sent(SentAppPrompt),
    Hold(HeldAppPrompt),
    /// These prompts wait no longer: sent, refused or expired.
    Release(Vec<String>),
}

/// One prompt waiting on the person's card, with what it takes to ask again after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldAppPrompt {
    pub(crate) id: String,
    pub(crate) owner: String,
    pub(crate) installation: String,
    pub(crate) agent_id: String,
    pub(crate) app_id: String,
    pub(crate) app_display_name: String,
    pub(crate) text: String,
    pub(crate) key: Option<String>,
    /// The person can answer until then.
    pub(crate) answer_by_ms: u64,
}

/// One prompt an App sent under its own key.
#[derive(Debug, Clone)]
pub(crate) struct SentAppPrompt {
    pub(crate) owner: String,
    pub(crate) installation: String,
    pub(crate) agent_id: String,
    pub(crate) key: String,
    pub(crate) prompt_id: String,
}

pub(super) struct AgentPermissionRequest {
    command: AgentPermissionCommand,
    response: mpsc::Sender<Result<(), &'static str>>,
}
impl std::fmt::Debug for AgentPermissionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentPermissionRequest(..)")
    }
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_agent_permissions (
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            decision TEXT NOT NULL, decided_at_ms INTEGER NOT NULL,
            PRIMARY KEY(owner_id, installation_id, agent_id));
         CREATE TABLE IF NOT EXISTS app_agent_sent_prompts (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            prompt_key TEXT NOT NULL, prompt_id TEXT NOT NULL,
            UNIQUE(owner_id, installation_id, agent_id, prompt_key));
         CREATE TABLE IF NOT EXISTS app_agent_held_prompts (
            sequence INTEGER PRIMARY KEY AUTOINCREMENT, held_id TEXT NOT NULL UNIQUE,
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            app_id TEXT NOT NULL, app_display_name TEXT NOT NULL, prompt_text TEXT NOT NULL,
            prompt_key TEXT, answer_by_ms INTEGER NOT NULL);",
    )?;
    let columns: Vec<String> = connection
        .prepare("PRAGMA table_info(app_agent_permissions)")?
        .query_map([], |row| row.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    if !columns.iter().any(|column| column == "kernel_id") {
        connection.execute_batch(
            "ALTER TABLE app_agent_permissions ADD COLUMN kernel_id TEXT;
             ALTER TABLE app_agent_permissions ADD COLUMN agent_label TEXT;",
        )?;
    }
    Ok(())
}

impl DurableKernelStateStore {
    pub(crate) fn app_agent_permission_command(
        &self,
        command: AgentPermissionCommand,
    ) -> Result<(), &'static str> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppAgentPermission(Box::new(
                AgentPermissionRequest { command, response },
            )))
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        crate::durable_state::await_writer_response(receiver).map_err(|_| "STORAGE_UNAVAILABLE")?
    }

    /// `kernel` is the other machine the agent is on; an answer counts for that place only.
    pub(crate) fn app_agent_permission(
        &self,
        owner: &str,
        installation: &str,
        agent_id: &str,
        kernel: Option<&str>,
    ) -> Result<Option<AgentPromptDecision>, &'static str> {
        let connection = self
            .lock_connection("durable_state.app_agent_permissions")
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let word: Option<String> = connection
            .query_row(
                "SELECT decision FROM app_agent_permissions
                 WHERE owner_id=?1 AND installation_id=?2 AND agent_id=?3 AND kernel_id IS ?4",
                params![owner, installation, agent_id, kernel],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        word.map(|word| AgentPromptDecision::from_word(&word).ok_or("STORAGE_UNAVAILABLE"))
            .transpose()
    }

    /// The prompt this App already sent to this agent under this key.
    pub(crate) fn app_agent_sent_prompt(
        &self,
        owner: &str,
        installation: &str,
        agent_id: &str,
        key: &str,
    ) -> Result<Option<String>, &'static str> {
        self.lock_connection("durable_state.app_agent_sent_prompts")
            .map_err(|_| "STORAGE_UNAVAILABLE")?
            .query_row(
                "SELECT prompt_id FROM app_agent_sent_prompts
                 WHERE owner_id=?1 AND installation_id=?2 AND agent_id=?3 AND prompt_key=?4",
                params![owner, installation, agent_id, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| "STORAGE_UNAVAILABLE")
    }

    /// Every prompt still waiting on a card, oldest first.
    pub(crate) fn app_agent_held_prompts(&self) -> Result<Vec<HeldAppPrompt>, &'static str> {
        let connection = self
            .lock_connection("durable_state.app_agent_held_prompts")
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let mut statement = connection
            .prepare(
                "SELECT held_id, owner_id, installation_id, agent_id, app_id, app_display_name,
                        prompt_text, prompt_key, answer_by_ms
                 FROM app_agent_held_prompts ORDER BY sequence",
            )
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let rows = statement
            .query_map([], |row| {
                Ok(HeldAppPrompt {
                    id: row.get(0)?,
                    owner: row.get(1)?,
                    installation: row.get(2)?,
                    agent_id: row.get(3)?,
                    app_id: row.get(4)?,
                    app_display_name: row.get(5)?,
                    text: row.get(6)?,
                    key: row.get(7)?,
                    answer_by_ms: row.get::<_, i64>(8)? as u64,
                })
            })
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        rows.collect::<Result<_, _>>()
            .map_err(|_| "STORAGE_UNAVAILABLE")
    }

    pub(crate) fn app_agent_permissions(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Vec<AgentPromptPermission>, &'static str> {
        let connection = self
            .lock_connection("durable_state.app_agent_permissions")
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let mut statement = connection
            .prepare(
                "SELECT agent_id, decision, decided_at_ms, kernel_id, agent_label
                 FROM app_agent_permissions
                 WHERE owner_id=?1 AND installation_id=?2 ORDER BY decided_at_ms, agent_id",
            )
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        let rows = statement
            .query_map(params![owner, installation], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        rows.map(|row| {
            let (agent_id, decision, decided_at_ms, kernel_id, label) =
                row.map_err(|_| "STORAGE_UNAVAILABLE")?;
            Ok(AgentPromptPermission {
                agent_id,
                decision: AgentPromptDecision::from_word(&decision).ok_or("STORAGE_UNAVAILABLE")?,
                decided_at_ms: decided_at_ms as u64,
                remote: kernel_id.map(|kernel_id| RemoteAgent {
                    kernel_id,
                    label: label.unwrap_or_default(),
                }),
            })
        })
        .collect()
    }
}

/// Kept answers, remembered prompts and waiting ones end with the installation's active release.
pub(crate) fn forget_inactive(
    connection: &Connection,
    owner: &str,
    installation: &str,
) -> rusqlite::Result<()> {
    for table in [
        "app_agent_permissions",
        "app_agent_sent_prompts",
        "app_agent_held_prompts",
    ] {
        connection.execute(
            &format!(
                "DELETE FROM {table} WHERE owner_id=?1 AND installation_id=?2
                   AND NOT EXISTS (SELECT 1 FROM app_installations
                                   WHERE installation_id=?2 AND active_json IS NOT NULL)"
            ),
            params![owner, installation],
        )?;
    }
    Ok(())
}

pub(super) fn execute(connection: &mut Connection, request: AgentPermissionRequest) {
    let result = apply(connection, request.command);
    let _ = request.response.send(result);
}

fn apply(connection: &mut Connection, command: AgentPermissionCommand) -> Result<(), &'static str> {
    let storage = |_| "STORAGE_UNAVAILABLE";
    let transaction = connection.transaction().map_err(storage)?;
    match command {
        AgentPermissionCommand::Keep {
            owner,
            installation,
            permission,
        } => {
            let others: i64 = transaction
                .query_row(
                    "SELECT count(*) FROM app_agent_permissions
                     WHERE owner_id=?1 AND installation_id=?2 AND agent_id<>?3",
                    params![owner, installation, permission.agent_id],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            if others >= MAX_KEPT {
                return Err("LIMIT_EXCEEDED");
            }
            transaction
                .execute(
                    "INSERT OR REPLACE INTO app_agent_permissions
                       (owner_id, installation_id, agent_id, decision, decided_at_ms, kernel_id,
                        agent_label)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        owner,
                        installation,
                        permission.agent_id,
                        permission.decision.word(),
                        permission.decided_at_ms as i64,
                        permission.remote.as_ref().map(|remote| &remote.kernel_id),
                        permission.remote.as_ref().map(|remote| &remote.label),
                    ],
                )
                .map_err(storage)?;
        }
        AgentPermissionCommand::Revoke {
            owner,
            installation,
            agent_id,
        } => {
            let removed = transaction
                .execute(
                    "DELETE FROM app_agent_permissions
                     WHERE owner_id=?1 AND installation_id=?2 AND agent_id=?3",
                    params![owner, installation, agent_id],
                )
                .map_err(storage)?;
            if removed == 0 {
                return Err("NOT_FOUND");
            }
        }
        AgentPermissionCommand::Sent(sent) => {
            transaction
                .execute(
                    "INSERT OR REPLACE INTO app_agent_sent_prompts
                       (owner_id, installation_id, agent_id, prompt_key, prompt_id)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        sent.owner,
                        sent.installation,
                        sent.agent_id,
                        sent.key,
                        sent.prompt_id
                    ],
                )
                .map_err(storage)?;
            transaction
                .execute(
                    "DELETE FROM app_agent_sent_prompts
                     WHERE owner_id=?1 AND installation_id=?2 AND sequence NOT IN (
                       SELECT sequence FROM app_agent_sent_prompts
                       WHERE owner_id=?1 AND installation_id=?2
                       ORDER BY sequence DESC LIMIT ?3)",
                    params![sent.owner, sent.installation, MAX_SENT],
                )
                .map_err(storage)?;
        }
        AgentPermissionCommand::Hold(held) => {
            transaction
                .execute(
                    "INSERT INTO app_agent_held_prompts
                       (held_id, owner_id, installation_id, agent_id, app_id, app_display_name,
                        prompt_text, prompt_key, answer_by_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        held.id,
                        held.owner,
                        held.installation,
                        held.agent_id,
                        held.app_id,
                        held.app_display_name,
                        held.text,
                        held.key,
                        held.answer_by_ms as i64,
                    ],
                )
                .map_err(storage)?;
        }
        AgentPermissionCommand::Release(ids) => {
            for id in ids {
                transaction
                    .execute(
                        "DELETE FROM app_agent_held_prompts WHERE held_id=?1",
                        params![id],
                    )
                    .map_err(storage)?;
            }
        }
    }
    transaction.commit().map_err(storage)
}
