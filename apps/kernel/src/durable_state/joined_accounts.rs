//! Row 1900: one person's accounts on this kernel become one. The order is noted here,
//! the kernel restarts, and the start carries it out before anybody can connect. This
//! table decides after a power cut: `ordered` starts from unchanged data, `moved` has
//! only the searchable history and the schedules left to follow, the rest is over.
use super::owner_enrollment::{failed, sql};
use super::DurableKernelStateStore;
use crate::error::DaemonError;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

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
            apps_put_aside_json TEXT NOT NULL DEFAULT '[]',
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
    copy_dir: &str,
    now_ms: u64,
) -> Result<i64, DaemonError> {
    tx.execute(
        "INSERT INTO joined_accounts (target, accounts_json, state, copy_dir, changed_at_ms)
         VALUES (?1, ?2, 'ordered', ?3, ?4)",
        params![
            target,
            serde_json::to_string(accounts).map_err(failed)?,
            copy_dir,
            time(now_ms)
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

pub(super) fn note_apps_put_aside_in(
    tx: &Transaction<'_>,
    id: i64,
    apps: &[String],
) -> Result<(), DaemonError> {
    tx.execute(
        "UPDATE joined_accounts SET apps_put_aside_json = ?1 WHERE id = ?2",
        params![serde_json::to_string(apps).map_err(failed)?, id],
    )
    .map_err(sql)?;
    Ok(())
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
                "SELECT id, target, accounts_json, state, copy_dir, reason, apps_put_aside_json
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
                    ))
                },
            )
            .optional()
            .map_err(sql)?;
        let Some((id, target, accounts, state, copy_dir, reason, apps)) = row else {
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
        }))
    }

    pub(crate) fn stored_holdings(&self, account: &str) -> Result<StoredHoldings, DaemonError> {
        let connection = self.lock_connection("owner.enroll")?;
        holdings_in(&connection, account).map_err(sql)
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
