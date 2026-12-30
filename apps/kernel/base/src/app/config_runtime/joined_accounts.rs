// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1900: one person's accounts on this kernel become one. Looking changes nothing.
//! The order makes a copy and is noted; the next start carries it out before anybody can
//! connect, so nothing runs during the change. Accounts of two people are never joined.
use crate::app::DaemonApp;
use crate::config::DaemonConfig;
use crate::durable_state::joined_accounts::{AppInSeveral, JoinOrder, JoinState, StoredHoldings};
use crate::error::DaemonError;
use crate::session::{unix_epoch_ms, RuntimeSession, DEFAULT_LOCAL_USER_ID};
use rusqlite::{Connection, OpenFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const COPIES: &str = "before-joining-accounts";
const COPY_KEPT_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Room for the change itself beside the copy.
const SPARE_BYTES: u64 = 64 * 1024 * 1024;

/// What one account has on this kernel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountHoldings {
    pub account: String,
    pub rooms: u64,
    pub agents: u64,
    pub stored: StoredHoldings,
    pub first_used_ms: Option<u64>,
    pub last_used_ms: Option<u64>,
}

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "accounts.join",
        message: message.into(),
    }
}

/// Everyone a Room belongs to in some way.
fn people_of(room: &RuntimeSession) -> BTreeSet<&str> {
    let members = room.members().iter().map(|member| member.user_id());
    let agents = room.agents().iter().map(|agent| agent.owner_user_id());
    std::iter::once(room.owner_user_id())
        .chain(members)
        .chain(agents)
        .collect()
}

impl DaemonApp {
    /// Every account with something stored here, and what it has.
    pub fn account_holdings(&self) -> Result<Vec<AccountHoldings>, DaemonError> {
        let mut found = self
            .durable_state
            .accounts_with_stored_things()?
            .into_iter()
            .map(|account| (account, AccountHoldings::default()))
            .collect::<BTreeMap<_, _>>();
        for room in self.sessions.list_all_sessions() {
            if room.host_daemon_id() != self.config.daemon_id {
                continue;
            }
            let entry = found.entry(room.owner_user_id().to_owned()).or_default();
            entry.rooms += u64::from(!room.is_hidden());
            entry.agents += self
                .agents
                .get_session_agents(room.id())
                .iter()
                .filter(|agent| !agent.hidden() && !agent.archived())
                .count() as u64;
            let (first, last) = (room.created_at_ms(), room.last_activity_at_ms());
            entry.first_used_ms = Some(entry.first_used_ms.map_or(first, |at| at.min(first)));
            entry.last_used_ms = Some(entry.last_used_ms.map_or(last, |at| at.max(last)));
        }
        found.remove(DEFAULT_LOCAL_USER_ID);
        found
            .into_iter()
            .map(|(account, holdings)| {
                Ok(AccountHoldings {
                    stored: self.durable_state.stored_holdings(&account)?,
                    account,
                    ..holdings
                })
            })
            .collect()
    }

    /// Every account but the signed-in one.
    fn other_account_holdings(&self) -> Result<Vec<AccountHoldings>, DaemonError> {
        let own = self.signed_in_person();
        let mut holdings = self.account_holdings()?;
        holdings.retain(|holdings| Some(holdings.account.as_str()) != own);
        Ok(holdings)
    }

    pub fn latest_account_join(&self) -> Result<Option<JoinOrder>, DaemonError> {
        self.durable_state.latest_join()
    }

    /// Apps in which more than one account has something stored, the signed-in one first.
    pub fn apps_in_several_accounts(
        &self,
        holdings: &[AccountHoldings],
    ) -> Result<Vec<AppInSeveral>, DaemonError> {
        let own = self.signed_in_person();
        let others = holdings.iter().map(|holdings| holdings.account.as_str());
        let accounts = own
            .into_iter()
            .chain(others.filter(|account| Some(*account) != own))
            .collect::<Vec<_>>();
        self.durable_state.apps_in_several(&accounts)
    }

    /// Whether `accounts` can become part of the signed-in one, and who that is. `apps`
    /// says for each App that several of them use whose copy goes on.
    pub fn check_account_join(
        &self,
        accounts: &[String],
        apps: &BTreeMap<String, String>,
    ) -> Result<(String, Vec<String>), DaemonError> {
        let target = self
            .signed_in_person()
            .ok_or_else(|| refused("sign in first"))?
            .to_owned();
        let accounts = accounts.iter().cloned().collect::<BTreeSet<_>>();
        let known = self.other_account_holdings()?;
        if accounts.is_empty()
            || accounts
                .iter()
                .any(|account| !known.iter().any(|holdings| &holdings.account == account))
        {
            return Err(refused(
                "choose accounts that have something on this device",
            ));
        }
        let accounts = accounts.into_iter().collect::<Vec<_>>();
        self.refuse_two_people(&target, &accounts)?;
        let taking_part = std::iter::once(target.as_str())
            .chain(accounts.iter().map(String::as_str))
            .collect::<Vec<_>>();
        let undecided = self
            .durable_state
            .apps_in_several(&taking_part)?
            .into_iter()
            .filter(|one| {
                !apps
                    .get(&one.app)
                    .is_some_and(|account| one.accounts.contains(account))
            })
            .map(|one| one.name)
            .collect::<Vec<_>>();
        if !undecided.is_empty() {
            return Err(refused(format!(
                "choose whose {} goes on: two of these accounts have something stored in it",
                undecided.join(" and whose ")
            )));
        }
        let open = self
            .durable_state
            .latest_join()?
            .is_some_and(|order| matches!(order.state, JoinState::Ordered | JoinState::Moved));
        if open {
            return Err(refused("accounts are being brought together already"));
        }
        Ok((target, accounts))
    }

    /// Notes the order for the next start. The caller has a fresh approval from `person`,
    /// who must still be signed in, and from every account in `accounts`. `copy` was made
    /// a moment ago for this order alone and goes if the order is refused.
    pub fn note_account_join(
        &self,
        person: &str,
        accounts: &[String],
        apps: &BTreeMap<String, String>,
        copy: PathBuf,
    ) -> Result<JoinOrder, DaemonError> {
        let ordered = self
            .check_account_join(accounts, apps)
            .and_then(|(target, accounts)| {
                if target != person {
                    return Err(refused("another account is signed in now"));
                }
                self.durable_state.order_join(
                    target,
                    accounts,
                    apps.clone(),
                    copy.display().to_string(),
                )?;
                self.durable_state
                    .latest_join()?
                    .ok_or_else(|| refused("the order was not noted"))
            });
        if ordered.is_err() {
            let _ = std::fs::remove_dir_all(&copy);
        }
        ordered
    }

    /// Carries out a noted order at a start, before the first client and the first run.
    /// If that cannot be done, everything stays as it was and the reason is kept.
    pub fn finish_account_join(&self) -> Result<(), DaemonError> {
        let Some(order) = self.durable_state.latest_join()? else {
            return Ok(());
        };
        let _pause_folder_revocation = self.app_control.pause_folder_grant_revocation();
        if order.state == JoinState::Ordered {
            let moved = if self.signed_in_person() == Some(order.target.as_str()) {
                self.refuse_two_people(&order.target, &order.accounts)
                    .and_then(|()| {
                        self.change_owners(&order.accounts, &order.target, Some(order.id))
                    })
                    .inspect(|_| {
                        // Agents that worked on through the restart, and their clients.
                        #[cfg(unix)]
                        crate::hot_reload::handed_over_things_change_owner(
                            &order.accounts,
                            &order.target,
                        );
                    })
            } else {
                Err(refused("another account is signed in now"))
            };
            if let Err(error) = moved {
                crate::logging::warn_with_fields(
                    "kernel",
                    "accounts were not brought together; nothing was changed",
                    serde_json::json!({"error": error.to_string()}),
                );
                return self.durable_state.settle_join(
                    order.id,
                    (JoinState::Ordered, JoinState::Failed),
                    Some(error.to_string()),
                );
            }
        }
        if matches!(order.state, JoinState::Ordered | JoinState::Moved) {
            match self.follow_joined_accounts(&order) {
                Ok(()) => self.durable_state.settle_join(
                    order.id,
                    (JoinState::Moved, JoinState::Done),
                    None,
                )?,
                Err(error) => crate::logging::warn_with_fields(
                    "kernel",
                    "searchable history and schedules follow at the next start",
                    serde_json::json!({"error": error.to_string()}),
                ),
            }
        }
        self.drop_old_copies(unix_epoch_ms());
        Ok(())
    }

    /// The files beside the durable state. Each step may run again.
    fn follow_joined_accounts(&self, order: &JoinOrder) -> Result<(), DaemonError> {
        // Move App folder grants, schedules, and workers before searchable history so a
        // retryable history error cannot leave grants stranded for the periodic reconciler.
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        for account in &order.accounts {
            self.app_control.enroll_owner(account, &order.target)?;
        }
        self.history_follows_owners(&order.accounts, &order.target)?;
        Ok(())
    }

    /// Two of these accounts in one Room are two people, or were used as two.
    fn refuse_two_people(&self, target: &str, accounts: &[String]) -> Result<(), DaemonError> {
        for room in self.sessions.list_all_sessions() {
            let people = people_of(&room);
            let together = accounts
                .iter()
                .map(String::as_str)
                .chain([target])
                .filter(|account| people.contains(account))
                .count();
            if together > 1 {
                return Err(refused(
                    "two of these accounts are in the same Room, so they stay separate",
                ));
            }
        }
        Ok(())
    }

    /// Copies are named after the time they were made and kept for 30 days.
    fn drop_old_copies(&self, now_ms: u64) {
        let Ok(copies) = std::fs::read_dir(copies_dir(&self.config)) else {
            return;
        };
        for copy in copies.flatten() {
            let made = copy.file_name().to_str().and_then(|name| name.parse().ok());
            if made.is_some_and(|made: u64| now_ms.saturating_sub(made) > COPY_KEPT_MS) {
                let _ = std::fs::remove_dir_all(copy.path());
            }
        }
    }
}

fn copies_dir(config: &DaemonConfig) -> PathBuf {
    config
        .durable_state_path()
        .parent()
        .unwrap_or(Path::new("."))
        .join(COPIES)
}

/// Copies everything the change writes: both databases and the sign-in file.
pub fn copy_before_join(config: &DaemonConfig) -> Result<PathBuf, DaemonError> {
    let failed = |error: &dyn std::fmt::Display| refused(format!("no copy was made: {error}"));
    let databases = [
        (config.durable_state_path(), "state.db"),
        (config.operational_history_path(), "operational.db"),
    ];
    let copies = copies_dir(config);
    create_private(&copies).map_err(|error| failed(&error))?;
    let needed = databases
        .iter()
        .map(|(path, _)| size_with_log(path))
        .sum::<u64>()
        .saturating_mul(2)
        .saturating_add(SPARE_BYTES);
    let free = fs2::available_space(&copies).map_err(|error| failed(&error))?;
    if free < needed {
        return Err(refused(format!(
            "not enough free space: {} MB needed, {} MB free",
            needed.div_ceil(1_000_000),
            free / 1_000_000
        )));
    }
    let copy = copies.join(unix_epoch_ms().to_string());
    create_private(&copy).map_err(|error| failed(&error))?;
    let made = (|| {
        for (source, name) in &databases {
            if source.exists() {
                let target = copy.join(name);
                copy_database(source, &target).map_err(|error| failed(&error))?;
                crate::history::pending_spool::copy_pending_spool_if_present(source, &target)
                    .map_err(|error| failed(&error))?;
            }
        }
        let sign_in = config.kernel_cloud_state_path();
        if sign_in.exists() {
            std::fs::copy(&sign_in, copy.join("cloud-relay.json"))
                .map_err(|error| failed(&error))?;
        }
        Ok(())
    })();
    if let Err(error) = made {
        let _ = std::fs::remove_dir_all(&copy);
        return Err(error);
    }
    Ok(copy)
}

fn create_private(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn size_with_log(database: &Path) -> u64 {
    let mut log = database.as_os_str().to_owned();
    log.push("-wal");
    [
        database.to_owned(),
        PathBuf::from(log),
        crate::history::pending_spool::pending_spool_path(database),
    ]
    .iter()
    .filter_map(|path| std::fs::metadata(path).ok())
    .map(|metadata| metadata.len())
    .sum()
}

/// One consistent picture of a database that is in use, opened and checked afterwards.
fn copy_database(source: &Path, copy: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let target = copy.to_str().ok_or("the folder's name cannot be used")?;
    let from = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    from.busy_timeout(std::time::Duration::from_secs(10))?;
    from.execute("VACUUM INTO ?1", [target])?;
    let made = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let verdict: String = made.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if verdict != "ok" {
        return Err(verdict.into());
    }
    let tables = |database: &Connection| -> rusqlite::Result<i64> {
        database.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))
    };
    if tables(&made)? != tables(&from)? {
        return Err("the copy is not complete".into());
    }
    std::fs::File::open(copy)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests;
