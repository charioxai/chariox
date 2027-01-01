// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! What the person decided about an App's actions for agents: one switch per group of the
//! signed manifest (Allow, Ask, Off), and the exceptions they gave one agent on a card
//! ("Always for this agent"). `runtime::app_agent_decision` reads these; an App never does.
//! They end with the installation's active release, an exception also with the account it names.
use super::{DurableKernelStateStore, DurableWriterRequest};
use chariox_app_package::v2::{group_of, AgentActionGroup};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// Exceptions per installation. The oldest makes room: its agent is asked again.
const MAX_EXCEPTIONS: i64 = 200;

/// Built-in Camera App id: Allow and Off only (row 2248); any stored Ask reads as Off.
pub const CAMERA_APP_ID: &str = "com.chariox.camera";

/// Later is stricter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSwitch {
    Allow,
    Ask,
    Off,
}

impl AgentSwitch {
    pub fn at_first(group: &AgentActionGroup) -> Self {
        if group.asks_at_first() {
            Self::Ask
        } else {
            Self::Allow
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        [Self::Allow, Self::Ask, Self::Off]
            .into_iter()
            .find(|value| value.word() == word)
    }
}

/// The values of a group's `per` fields in one call; `None` where the call leaves one out.
pub type ExceptionScope = BTreeMap<String, Option<String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentException {
    pub id: String,
    pub group: String,
    pub agent_id: String,
    /// Display name stored for remote or outside agents that are not in the local agent store.
    pub agent_label: Option<String>,
    pub scope: ExceptionScope,
    pub created_at_ms: u64,
    pub uses: u64,
    pub last_used_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRules {
    /// The switches the person set; a group without one stands at its start value.
    pub switches: BTreeMap<String, AgentSwitch>,
    pub exceptions: Vec<AgentException>,
    /// True for apps that have only Allow and Off (Camera, row 2248): Ask becomes Off.
    pub no_ask: bool,
}

impl AgentRules {
    pub fn switch(&self, group: &AgentActionGroup) -> AgentSwitch {
        let value = self
            .switches
            .get(&group.id)
            .copied()
            .unwrap_or_else(|| AgentSwitch::at_first(group));
        if self.no_ask && value == AgentSwitch::Ask {
            AgentSwitch::Off
        } else {
            value
        }
    }
}

pub enum AgentRuleCommand {
    SetSwitch {
        group: String,
        value: AgentSwitch,
    },
    /// An agent's word: it stands only where the person's is not stricter when it is written.
    Tighten {
        group: String,
        value: AgentSwitch,
    },
    /// Ask for a group that costs money, by an agent for the owner. Refused while the group is Off and an "Always" of the
    /// person would let a payment run without a card.
    AskAboutSpending {
        group: String,
    },
    /// Refused while the group is Off: the person turned it off after they answered the card.
    AddException(AgentException),
    EndException {
        id: String,
    },
    CountUse {
        id: String,
        now_ms: u64,
    },
    /// The active release says something else about its actions than the one before it.
    CarryOver {
        groups: Vec<AgentActionGroup>,
        db_path: PathBuf,
    },
}

pub struct AgentRuleRequest {
    owner: String,
    installation: String,
    command: AgentRuleCommand,
    response: mpsc::Sender<Result<(), &'static str>>,
}
impl std::fmt::Debug for AgentRuleRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentRuleRequest(..)")
    }
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "DROP TABLE IF EXISTS app_standing_permissions;
         CREATE TABLE IF NOT EXISTS app_agent_rules (
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, group_id TEXT NOT NULL,
            value TEXT NOT NULL, PRIMARY KEY(owner_id, installation_id, group_id));
         CREATE TABLE IF NOT EXISTS app_agent_exceptions (
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, exception_id TEXT NOT NULL,
            group_id TEXT NOT NULL, agent_id TEXT NOT NULL, scope_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL, uses INTEGER NOT NULL DEFAULT 0, last_used_ms INTEGER,
            agent_label TEXT,
            PRIMARY KEY(owner_id, installation_id, exception_id),
            UNIQUE(owner_id, installation_id, group_id, agent_id, scope_json));
         CREATE TABLE IF NOT EXISTS app_agent_groups (
            owner_id TEXT NOT NULL, installation_id TEXT NOT NULL, groups_json TEXT NOT NULL,
            PRIMARY KEY(owner_id, installation_id));",
    )?;
    let columns: Vec<String> = connection
        .prepare("PRAGMA table_info(app_agent_exceptions)")?
        .query_map([], |row| row.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    if !columns.iter().any(|column| column == "agent_label") {
        connection
            .execute_batch("ALTER TABLE app_agent_exceptions ADD COLUMN agent_label TEXT;")?;
    }
    Ok(())
}

const STORAGE: &str = "STORAGE_UNAVAILABLE";

impl DurableKernelStateStore {
    pub fn app_agent_rule_command(
        &self,
        owner: &str,
        installation: &str,
        command: AgentRuleCommand,
    ) -> Result<(), &'static str> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppAgentRule(Box::new(
                AgentRuleRequest {
                    owner: owner.to_owned(),
                    installation: installation.to_owned(),
                    command,
                    response,
                },
            )))
            .map_err(|_| STORAGE)?;
        crate::durable_state::await_writer_response(receiver).map_err(|_| STORAGE)?
    }

    /// The person's rules for the active release, whose groups are `groups`. The first read
    /// after an update carries them over to the new groups; there is no other way to a rule.
    pub fn app_agent_rules(
        &self,
        owner: &str,
        installation: &str,
        groups: &[AgentActionGroup],
    ) -> Result<AgentRules, &'static str> {
        let known = {
            let connection = self
                .lock_connection("durable_state.app_agent_rules")
                .map_err(|_| STORAGE)?;
            known_groups(&connection, owner, installation).map_err(|_| STORAGE)?
        };
        if known.as_deref() != Some(groups) {
            self.app_agent_rule_command(
                owner,
                installation,
                AgentRuleCommand::CarryOver {
                    groups: groups.to_vec(),
                    db_path: self.path().to_path_buf(),
                },
            )?;
        }
        let rules = {
            let connection = self
                .lock_connection("durable_state.app_agent_rules")
                .map_err(|_| STORAGE)?;
            read(&connection, owner, installation).map_err(|_| STORAGE)?
        };
        #[cfg(any(test, feature = "test-support"))]
        self.after_app_agent_rules_read.run();
        Ok(rules)
    }
}

impl DurableKernelStateStore {
    /// The owner's active installations of one App.
    pub fn active_app_installations_of(
        &self,
        owner: &str,
        app_id: &str,
    ) -> Result<Vec<String>, &'static str> {
        let connection = self
            .lock_connection("durable_state.active_app_installations_of")
            .map_err(|_| STORAGE)?;
        let ids = connection
            .prepare(
                "SELECT installation_id FROM app_installations
                 WHERE owner_id=?1 AND app_id=?2 AND active_json IS NOT NULL",
            )
            .and_then(|mut query| {
                query
                    .query_map(params![owner, app_id], |row| row.get(0))?
                    .collect()
            })
            .map_err(|_| STORAGE)?;
        Ok(ids)
    }
}

fn corrupt(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

fn known_groups(
    connection: &Connection,
    owner: &str,
    installation: &str,
) -> rusqlite::Result<Option<Vec<AgentActionGroup>>> {
    let json: Option<String> = connection
        .query_row(
            "SELECT groups_json FROM app_agent_groups WHERE owner_id=?1 AND installation_id=?2",
            params![owner, installation],
            |row| row.get(0),
        )
        .optional()?;
    json.map(|json| serde_json::from_str(&json).map_err(corrupt))
        .transpose()
}

fn is_camera_installation(connection: &Connection, owner: &str, installation: &str) -> bool {
    connection
        .query_row(
            "SELECT app_id FROM app_installations WHERE owner_id=?1 AND installation_id=?2",
            params![owner, installation],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .is_some_and(|app_id| app_id == CAMERA_APP_ID)
}

fn read(connection: &Connection, owner: &str, installation: &str) -> rusqlite::Result<AgentRules> {
    let no_ask = is_camera_installation(connection, owner, installation);
    let switches = connection
        .prepare(
            "SELECT group_id, value FROM app_agent_rules WHERE owner_id=?1 AND installation_id=?2",
        )?
        .query_map(params![owner, installation], |row| {
            let (group, word): (String, String) = (row.get(0)?, row.get(1)?);
            // An unreadable switch is Off, never looser than what the person set.
            // Row 2248: for Camera, a stored Ask becomes Off, never Allow.
            let mut value = AgentSwitch::from_word(&word).unwrap_or(AgentSwitch::Off);
            if no_ask && value == AgentSwitch::Ask {
                value = AgentSwitch::Off;
            }
            Ok((group, value))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let exceptions = connection
        .prepare(
            "SELECT exception_id, group_id, agent_id, scope_json, created_at_ms, uses, last_used_ms, agent_label
             FROM app_agent_exceptions WHERE owner_id=?1 AND installation_id=?2
             ORDER BY created_at_ms, exception_id",
        )?
        .query_map(params![owner, installation], |row| {
            Ok(AgentException {
                id: row.get(0)?,
                group: row.get(1)?,
                agent_id: row.get(2)?,
                agent_label: row.get(7)?,
                scope: serde_json::from_str(&row.get::<_, String>(3)?).map_err(corrupt)?,
                created_at_ms: row.get::<_, i64>(4)? as u64,
                uses: row.get::<_, i64>(5)? as u64,
                last_used_ms: row.get::<_, Option<i64>>(6)?.map(|ms| ms as u64),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(AgentRules {
        switches,
        exceptions,
        no_ask,
    })
}

/// An exception that names an account ends with its binding: a binding to another Vault entry
/// may be another person's account.
pub fn forget_account(
    connection: &Connection,
    owner: &str,
    installation: &str,
    account: &str,
) -> rusqlite::Result<()> {
    connection.execute(
        "DELETE FROM app_agent_exceptions WHERE owner_id=?1 AND installation_id=?2
           AND EXISTS (SELECT 1 FROM json_each(scope_json) WHERE value=?3)",
        params![owner, installation, account],
    )?;
    Ok(())
}

/// The person's rules end with the installation's active release.
pub fn forget_inactive(
    connection: &Connection,
    owner: &str,
    installation: &str,
) -> rusqlite::Result<()> {
    for table in [
        "app_agent_rules",
        "app_agent_exceptions",
        "app_agent_groups",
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

pub fn execute(connection: &mut Connection, request: AgentRuleRequest) {
    let result = apply(
        connection,
        &request.owner,
        &request.installation,
        request.command,
    );
    let _ = request.response.send(result);
}

fn apply(
    connection: &mut Connection,
    owner: &str,
    installation: &str,
    command: AgentRuleCommand,
) -> Result<(), &'static str> {
    let storage = |_| STORAGE;
    let transaction = connection.transaction().map_err(storage)?;
    let changed = match command {
        AgentRuleCommand::SetSwitch { group, value } => {
            set_switch(&transaction, owner, installation, &group, value).map_err(storage)?
        }
        AgentRuleCommand::Tighten { group, value } => {
            let rules = read(&transaction, owner, installation).map_err(storage)?;
            match rules.switches.get(&group) {
                Some(now) if *now >= value => 1,
                _ => {
                    set_switch(&transaction, owner, installation, &group, value).map_err(storage)?
                }
            }
        }
        AgentRuleCommand::AskAboutSpending { group } => {
            let rules = read(&transaction, owner, installation).map_err(storage)?;
            if rules.switches.get(&group) == Some(&AgentSwitch::Off)
                && rules
                    .exceptions
                    .iter()
                    .any(|exception| exception.group == group)
            {
                return Err("PERSON_ONLY");
            }
            set_switch(&transaction, owner, installation, &group, AgentSwitch::Ask)
                .map_err(storage)?
        }
        AgentRuleCommand::AddException(exception) => {
            let rules = read(&transaction, owner, installation).map_err(storage)?;
            if rules.switches.get(&exception.group) == Some(&AgentSwitch::Off) {
                return Err("TURNED_OFF");
            }
            add_exception(&transaction, owner, installation, exception).map_err(storage)?
        }
        AgentRuleCommand::EndException { id } => transaction
            .execute(
                "DELETE FROM app_agent_exceptions
                 WHERE owner_id=?1 AND installation_id=?2 AND exception_id=?3",
                params![owner, installation, id],
            )
            .map_err(storage)?,
        // The person took the exception back or turned its group off since it was read: the call
        // reads their rules again.
        AgentRuleCommand::CountUse { id, now_ms } => transaction
            .execute(
                "UPDATE app_agent_exceptions SET uses=uses+1, last_used_ms=?4
                 WHERE owner_id=?1 AND installation_id=?2 AND exception_id=?3
                   AND NOT EXISTS (
                     SELECT 1 FROM app_agent_rules AS rule
                     WHERE rule.owner_id=?1 AND rule.installation_id=?2
                       AND rule.group_id=app_agent_exceptions.group_id AND rule.value='off')",
                params![owner, installation, id, now_ms as i64],
            )
            .map_err(storage)?,
        AgentRuleCommand::CarryOver { groups, db_path } => {
            carry_over(&transaction, owner, installation, &groups, &db_path).map_err(storage)?;
            1
        }
    };
    if changed == 0 {
        return Err("NOT_FOUND");
    }
    transaction.commit().map_err(storage)
}

fn set_switch(
    connection: &Connection,
    owner: &str,
    installation: &str,
    group: &str,
    value: AgentSwitch,
) -> rusqlite::Result<usize> {
    connection.execute(
        "INSERT OR REPLACE INTO app_agent_rules(owner_id, installation_id, group_id, value)
         VALUES (?1, ?2, ?3, ?4)",
        params![owner, installation, group, value.word()],
    )
}

fn add_exception(
    connection: &Connection,
    owner: &str,
    installation: &str,
    exception: AgentException,
) -> rusqlite::Result<usize> {
    let scope = serde_json::to_string(&exception.scope).map_err(corrupt)?;
    let added = connection.execute(
        "INSERT OR REPLACE INTO app_agent_exceptions
           (owner_id, installation_id, exception_id, group_id, agent_id, scope_json, created_at_ms, agent_label)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            owner,
            installation,
            exception.id,
            exception.group,
            exception.agent_id,
            scope,
            exception.created_at_ms as i64,
            exception.agent_label,
        ],
    )?;
    connection.execute(
        "DELETE FROM app_agent_exceptions WHERE owner_id=?1 AND installation_id=?2
           AND exception_id NOT IN (
             SELECT exception_id FROM app_agent_exceptions
             WHERE owner_id=?1 AND installation_id=?2
             ORDER BY created_at_ms DESC, exception_id DESC LIMIT ?3)",
        params![owner, installation, MAX_EXCEPTIONS],
    )?;
    Ok(added)
}

/// An update never makes anything looser by itself: a group keeps the strictest value its
/// actions had before, and an exception only lives on in a group that did not grow.
fn carry_over(
    connection: &Connection,
    owner: &str,
    installation: &str,
    groups: &[AgentActionGroup],
    db_path: &Path,
) -> rusqlite::Result<()> {
    if let Some(before) = known_groups(connection, owner, installation)? {
        let rules = read(connection, owner, installation)?;
        connection.execute(
            "DELETE FROM app_agent_rules WHERE owner_id=?1 AND installation_id=?2",
            params![owner, installation],
        )?;
        for group in groups {
            let start = if rules.no_ask && AgentSwitch::at_first(group) == AgentSwitch::Ask {
                AgentSwitch::Off
            } else {
                AgentSwitch::at_first(group)
            };
            let mut value = carried_switch(&before, &rules, group);
            if rules.no_ask && value == AgentSwitch::Ask {
                value = AgentSwitch::Off;
            }
            if value != start || rules.switches.contains_key(&group.id) {
                set_switch(connection, owner, installation, &group.id, value)?;
            }
        }
        for exception in rules.exceptions {
            let find = |groups: &[AgentActionGroup]| {
                groups
                    .iter()
                    .find(|group| group.id == exception.group)
                    .cloned()
            };
            let lives_on = match (find(&before), find(groups)) {
                (Some(old), Some(new)) => {
                    new.per == old.per
                        && new.labels.is_subset(&old.labels)
                        && new
                            .actions
                            .iter()
                            .all(|action| old.actions.contains(action))
                }
                _ => false,
            };
            if !lives_on {
                connection.execute(
                    "DELETE FROM app_agent_exceptions
                     WHERE owner_id=?1 AND installation_id=?2 AND exception_id=?3",
                    params![owner, installation, exception.id],
                )?;
            }
        }
    } else {
        carry_over_v010_mail_disabled(connection, owner, installation, groups, db_path)?;
    }
    connection.execute(
        "INSERT OR REPLACE INTO app_agent_groups(owner_id, installation_id, groups_json)
         VALUES (?1, ?2, ?3)",
        params![
            owner,
            installation,
            serde_json::to_string(groups).map_err(corrupt)?
        ],
    )?;
    Ok(())
}

fn carried_switch(
    before: &[AgentActionGroup],
    rules: &AgentRules,
    group: &AgentActionGroup,
) -> AgentSwitch {
    let start = AgentSwitch::at_first(group);
    let own = match before.iter().find(|old| old.id == group.id) {
        // The person's own word stands, unless the group now does more than they knew.
        Some(old) if start <= AgentSwitch::at_first(old) => rules.switch(old),
        Some(old) => rules.switch(old).max(start),
        None => start,
    };
    group
        .actions
        .iter()
        .filter_map(|action| group_of(before, action))
        .map(|old| rules.switch(old))
        .fold(own, AgentSwitch::max)
}

#[cfg(test)]
mod tests;

const MAIL_APP_ID: &str = "com.chariox.mail";

/// v0.1.0 Mail stored turned-off agent actions in `mail.db`'s `preferences` table under
/// `disabledAgentActions`. Carry them over once on the first read after updating so anything the
/// person turned off stays Off; nothing turned off stays Allow.
fn carry_over_v010_mail_disabled(
    connection: &Connection,
    owner: &str,
    installation: &str,
    groups: &[AgentActionGroup],
    db_path: &Path,
) -> rusqlite::Result<()> {
    let app_id: Option<String> = connection
        .query_row(
            "SELECT app_id FROM app_installations WHERE owner_id=?1 AND installation_id=?2",
            params![owner, installation],
            |row| row.get(0),
        )
        .optional()?;
    if app_id.as_deref() != Some(MAIL_APP_ID) {
        return Ok(());
    }
    let Ok(root) = chariox_app_runtime::worker_process::wasm::storage::root(db_path) else {
        return Ok(());
    };
    let mail_db = root
        .join(chariox_app_runtime::worker_process::wasm::storage::installation(installation))
        .join("data")
        .join("mail.db");
    if !mail_db.is_file() {
        return Ok(());
    }
    let Some(disabled) = read_v010_mail_disabled_actions(&mail_db) else {
        // An unreadable v0.1.0 preference record fails closed: never looser than before.
        for group in groups {
            connection.execute(
                "INSERT OR IGNORE INTO app_agent_rules(owner_id, installation_id, group_id, value)
                 VALUES (?1, ?2, ?3, ?4)",
                params![owner, installation, group.id, AgentSwitch::Off.word()],
            )?;
        }
        return Ok(());
    };
    for action in disabled {
        if let Some(group) = group_of(groups, &action) {
            connection.execute(
                "INSERT OR IGNORE INTO app_agent_rules(owner_id, installation_id, group_id, value)
                 VALUES (?1, ?2, ?3, ?4)",
                params![owner, installation, group.id, AgentSwitch::Off.word()],
            )?;
        }
    }
    Ok(())
}

/// Returns `Some(actions)` when `mail.db` has a valid (or absent) `preferences` row, or `None`
/// if an existing `mail.db` cannot be read or parsed.
fn read_v010_mail_disabled_actions(mail_db: &Path) -> Option<Vec<String>> {
    let mail_conn = Connection::open_with_flags(
        mail_db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .or_else(|_| {
        Connection::open_with_flags(
            mail_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    })
    .ok()?;
    let _ = mail_conn.busy_timeout(Duration::from_millis(500));
    let value_json: Option<String> = match mail_conn
        .query_row(
            "SELECT value_json FROM preferences WHERE key = 'global'",
            [],
            |row| row.get(0),
        )
        .optional()
    {
        Ok(value) => value,
        Err(rusqlite::Error::SqliteFailure(_, Some(ref msg))) if msg.contains("no such table") => {
            return Some(Vec::new());
        }
        Err(_) => return None,
    };
    let Some(raw) = value_json else {
        return Some(Vec::new());
    };
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    match parsed.get("disabledAgentActions") {
        None | Some(serde_json::Value::Null) => Some(Vec::new()),
        Some(serde_json::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(item.as_str()?.to_owned());
            }
            Some(out)
        }
        Some(_) => None,
    }
}
