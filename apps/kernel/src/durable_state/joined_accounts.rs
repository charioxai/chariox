//! Row 1900: one person's accounts on this kernel become one. The order is noted here,
//! the kernel restarts, and the start carries it out before anybody can connect. This
//! table decides after a power cut: `ordered` starts from unchanged data, `moved` has
//! only the searchable history and the schedules left to follow, the rest is over.
use super::owner_enrollment::{failed, sql};
use super::DurableKernelStateStore;
use crate::error::DaemonError;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinState {
    Ordered,
    Moved,
    Done,
    Failed,
}
impl JoinState {
    fn name(self) -> &'static str {
        match self {
            Self::Ordered => "ordered",
            Self::Moved => "moved",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// Accounts that become one: everything of `accounts` belongs to `target` afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JoinOrder {
    pub(crate) id: i64,
    pub(crate) target: String,
    pub(crate) accounts: Vec<String>,
    pub(crate) state: JoinState,
    /// The copy made before the change, the only way back.
    pub(crate) copy_dir: String,
    /// Why nothing was changed.
    pub(crate) reason: Option<String>,
    /// Apps both accounts had: these stay stored with their data, but do not run.
    pub(crate) apps_put_aside: Vec<String>,
    /// Unsent drafts and Desks that did not fit into one account any more.
    pub(crate) left_out: u64,
}

/// An App in which more than one account has something stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppInSeveral {
    pub(crate) app: String,
    pub(crate) name: String,
    pub(crate) accounts: Vec<String>,
}

/// One running installation of an App.
pub(super) struct ActiveApp {
    pub(super) owner: String,
    pub(super) installation: String,
    pub(super) generation: i64,
    has_data: bool,
}

/// What one account has on this kernel besides its Rooms and agents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct StoredHoldings {
    pub(crate) texts: u64,
    pub(crate) apps: u64,
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS joined_accounts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            target TEXT NOT NULL,
            accounts_json TEXT NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('ordered','moved','done','failed')),
            copy_dir TEXT NOT NULL,
            reason TEXT,
            apps_json TEXT NOT NULL DEFAULT '{}',
            apps_put_aside_json TEXT NOT NULL DEFAULT '[]',
            left_out INTEGER NOT NULL DEFAULT 0,
            changed_at_ms INTEGER NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS joined_accounts_open
            ON joined_accounts((1)) WHERE state IN ('ordered','moved');",
    )
}

/// Notes the order. The index allows one open order.
pub(super) fn order_in(
    tx: &Transaction<'_>,
    target: &str,
    accounts: &[String],
    apps: &BTreeMap<String, String>,
    copy_dir: &str,
    now_ms: u64,
) -> Result<i64, DaemonError> {
    tx.execute(
        "INSERT INTO joined_accounts
             (target, accounts_json, state, copy_dir, changed_at_ms, apps_json)
         VALUES (?1, ?2, 'ordered', ?3, ?4, ?5)",
        params![
            target,
            serde_json::to_string(accounts).map_err(failed)?,
            copy_dir,
            time(now_ms),
            serde_json::to_string(apps).map_err(failed)?,
        ],
    )
    .map_err(sql)?;
    Ok(tx.last_insert_rowid())
}

/// Moves an order on, only from the state it must be in.
pub(super) fn advance_in(
    tx: &Transaction<'_>,
    id: i64,
    (from, to): (JoinState, JoinState),
    reason: Option<&str>,
    now_ms: u64,
) -> Result<(), DaemonError> {
    let changed = tx
        .execute(
            "UPDATE joined_accounts SET state = ?1, reason = ?2, changed_at_ms = ?3
             WHERE id = ?4 AND state = ?5",
            params![to.name(), reason, time(now_ms), id, from.name()],
        )
        .map_err(sql)?;
    if changed != 1 {
        return Err(failed(format!("order {id} is not {}", from.name())));
    }
    Ok(())
}

pub(super) fn note_result_in(
    tx: &Transaction<'_>,
    id: i64,
    apps_put_aside: &[String],
    left_out: u64,
) -> Result<(), DaemonError> {
    tx.execute(
        "UPDATE joined_accounts SET apps_put_aside_json = ?1, left_out = ?2 WHERE id = ?3",
        params![
            serde_json::to_string(apps_put_aside).map_err(failed)?,
            i64::try_from(left_out).unwrap_or(i64::MAX),
            id
        ],
    )
    .map_err(sql)?;
    Ok(())
}

/// The Apps of `accounts` that run, by App.
fn active_apps_in(
    connection: &Connection,
    database: &Path,
    accounts: &[&str],
) -> Result<BTreeMap<String, Vec<ActiveApp>>, DaemonError> {
    let mut found = BTreeMap::<String, Vec<ActiveApp>>::new();
    let mut statement = connection
        .prepare(
            "SELECT app_id, installation_id, generation,
                EXISTS(SELECT 1 FROM app_state_values v WHERE v.installation_id = i.installation_id)
             FROM app_installations i
             WHERE owner_id = ?1 AND channel = 'release' AND active_json IS NOT NULL
             ORDER BY installation_id",
        )
        .map_err(sql)?;
    for account in accounts {
        let rows = statement
            .query_map([account], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    ActiveApp {
                        owner: (*account).to_owned(),
                        installation: row.get(1)?,
                        generation: row.get(2)?,
                        has_data: row.get(3)?,
                    },
                ))
            })
            .map_err(sql)?;
        for row in rows {
            let (app, mut active) = row.map_err(sql)?;
            active.has_data |= has_files(database, &active.installation);
            found.entry(app).or_default().push(active);
        }
    }
    Ok(found)
}

/// Whether an App has written files of its own, as Mail and Calendar do. What cannot be
/// read counts as data: then the person decides.
fn has_files(database: &Path, installation: &str) -> bool {
    use chariox_app_runtime::worker_process::wasm::storage;
    fn any_in(folder: &Path) -> std::io::Result<bool> {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if any_in(&entry.path())? {
                    return Ok(true);
                }
            } else if !kind.is_file() || entry.metadata()?.len() > 0 {
                return Ok(true);
            }
        }
        Ok(false)
    }
    let Ok(root) = storage::root(database) else {
        return true;
    };
    let data = root.join(storage::installation(installation)).join("data");
    any_in(&data).unwrap_or_else(|error| error.kind() != std::io::ErrorKind::NotFound)
}

fn with_data(active: &[ActiveApp]) -> BTreeSet<&str> {
    active
        .iter()
        .filter(|one| one.has_data)
        .map(|one| one.owner.as_str())
        .collect()
}

/// One account runs an App once. Answers the installations that give way in this order.
/// The account that has something stored in the App keeps it; when several have, only the
/// person can say which.
pub(super) fn apps_giving_way_in(
    tx: &Transaction<'_>,
    database: &Path,
    order: i64,
) -> Result<Vec<ActiveApp>, DaemonError> {
    let (target, accounts, chosen): (String, String, String) = tx
        .query_row(
            "SELECT target, accounts_json, apps_json FROM joined_accounts WHERE id = ?1",
            [order],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(sql)?;
    let accounts: Vec<String> = serde_json::from_str(&accounts).map_err(failed)?;
    let chosen: BTreeMap<String, String> = serde_json::from_str(&chosen).map_err(failed)?;
    let taking_part = std::iter::once(target.as_str())
        .chain(accounts.iter().map(String::as_str))
        .collect::<Vec<_>>();
    let mut giving_way = Vec::new();
    for (app, active) in active_apps_in(tx, database, &taking_part)? {
        let holders = with_data(&active);
        let keeps = match holders.len() {
            // The signed-in account comes first.
            0 => active[0].owner.clone(),
            1 => holders.iter().copied().collect::<String>(),
            _ => chosen
                .get(&app)
                .filter(|account| holders.contains(account.as_str()))
                .cloned()
                .ok_or_else(|| {
                    failed(format!(
                        "two of these accounts have something stored in the App {app} now; choose whose goes on"
                    ))
                })?,
        };
        giving_way.extend(active.into_iter().filter(|one| one.owner != keeps));
    }
    Ok(giving_way)
}

pub(super) fn holdings_in(
    connection: &Connection,
    account: &str,
) -> rusqlite::Result<StoredHoldings> {
    let count = |statement: &str| -> rusqlite::Result<u64> {
        let found: i64 = connection.query_row(statement, [account], |row| row.get(0))?;
        Ok(u64::try_from(found).unwrap_or_default())
    };
    Ok(StoredHoldings {
        texts: count("SELECT COUNT(*) FROM sms_messages WHERE owner_user_id = ?1")?,
        apps: count("SELECT COUNT(*) FROM app_installations WHERE owner_id = ?1")?,
    })
}

fn time(now_ms: u64) -> i64 {
    i64::try_from(now_ms).unwrap_or(i64::MAX)
}

impl DurableKernelStateStore {
    /// The newest order, open or over.
    pub(crate) fn latest_join(&self) -> Result<Option<JoinOrder>, DaemonError> {
        let connection = self.lock_connection("owner.enroll")?;
        let row = connection
            .query_row(
                "SELECT id, target, accounts_json, state, copy_dir, reason, apps_put_aside_json,
                    left_out
                 FROM joined_accounts ORDER BY id DESC LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(sql)?;
        let Some((id, target, accounts, state, copy_dir, reason, apps, left_out)) = row else {
            return Ok(None);
        };
        let state = [
            JoinState::Ordered,
            JoinState::Moved,
            JoinState::Done,
            JoinState::Failed,
        ]
        .into_iter()
        .find(|known| known.name() == state)
        .ok_or_else(|| failed(format!("unknown state {state}")))?;
        Ok(Some(JoinOrder {
            id,
            target,
            accounts: serde_json::from_str(&accounts).map_err(failed)?,
            state,
            copy_dir,
            reason,
            apps_put_aside: serde_json::from_str(&apps).map_err(failed)?,
            left_out: u64::try_from(left_out).unwrap_or_default(),
        }))
    }

    pub(crate) fn stored_holdings(&self, account: &str) -> Result<StoredHoldings, DaemonError> {
        let connection = self.lock_connection("owner.enroll")?;
        holdings_in(&connection, account).map_err(sql)
    }

    /// Apps in which more than one of `accounts` has something stored.
    pub(crate) fn apps_in_several(
        &self,
        accounts: &[&str],
    ) -> Result<Vec<AppInSeveral>, DaemonError> {
        let found = {
            let connection = self.lock_connection("owner.enroll")?;
            active_apps_in(&connection, self.path(), accounts)?
        };
        let mut several = Vec::new();
        for (app, active) in found {
            let holders = with_data(&active);
            if holders.len() < 2 {
                continue;
            }
            let first = &active[0];
            let name = self
                .get_app_installation(&first.owner, &first.installation)
                .ok()
                .and_then(|one| one.active?.release.display_name)
                .unwrap_or_else(|| app.clone());
            several.push(AppInSeveral {
                accounts: accounts
                    .iter()
                    .filter(|account| holders.contains(**account))
                    .map(|account| (*account).to_owned())
                    .collect(),
                app,
                name,
            });
        }
        Ok(several)
    }

    /// Accounts that have texts or Apps here, with or without a Room.
    pub(crate) fn accounts_with_stored_things(&self) -> Result<Vec<String>, DaemonError> {
        let connection = self.lock_connection("owner.enroll")?;
        let mut statement = connection
            .prepare(
                "SELECT owner_user_id FROM sms_messages UNION SELECT owner_id FROM app_installations",
            )
            .map_err(sql)?;
        let found = statement
            .query_map([], |row| row.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(sql)?;
        Ok(found)
    }
}
