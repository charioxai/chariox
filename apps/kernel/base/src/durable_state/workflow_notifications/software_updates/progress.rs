// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Each project follows the public archive independently. Its first recipient
//! starts at the current hour, even if an earlier subscription used this source.
use super::super::{decode, encode, sql, WorkflowNotificationSubscription};
use super::{
    apply_batch, archive::ArchiveFile, error, identity, unix_epoch_ms, DaemonError,
    DurableKernelStateStore, NotificationOperation, NotificationOutcome, RuntimeProject, Update,
};
use rusqlite::{params, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Position {
    started_ms: u64,
    next_hour: u64,
    warnings: Option<String>,
    delay: Delay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Delay {
    None,
    Pending,
    Reported,
}

fn key(source: &str) -> String {
    format!("software_updates_archive:{source}")
}

pub(in super::super) fn start(
    tx: &Transaction<'_>,
    sub: &WorkflowNotificationSubscription,
) -> Result<(), DaemonError> {
    let now = unix_epoch_ms();
    let position = Position {
        started_ms: now,
        next_hour: now / 3_600_000,
        warnings: None,
        delay: Delay::None,
    };
    tx.execute(
        "INSERT INTO durable_state_metadata(owner_id,metadata_key,metadata_value,updated_at_ms)
         VALUES(?1,?2,?3,?4)
         ON CONFLICT(owner_id,metadata_key) DO UPDATE SET
         metadata_value=excluded.metadata_value,updated_at_ms=excluded.updated_at_ms",
        params![
            sub.owner_user_id,
            key(&sub.source_id),
            encode(&position)?,
            now as i64
        ],
    )
    .map_err(sql)?;
    Ok(())
}

pub struct Advance {
    owner: String,
    source: String,
    before: Position,
    after: Position,
}

impl Advance {
    pub(in super::super) fn apply(
        self,
        tx: &Transaction<'_>,
    ) -> Result<NotificationOutcome, DaemonError> {
        // A download that began before a new first attach cannot move its cursor.
        let changed = tx
            .execute(
                "UPDATE durable_state_metadata SET metadata_value=?4, updated_at_ms=?5
             WHERE owner_id=?1 AND metadata_key=?2 AND metadata_value=?3",
                params![
                    self.owner,
                    key(&self.source),
                    encode(&self.before)?,
                    encode(&self.after)?,
                    unix_epoch_ms() as i64
                ],
            )
            .map_err(sql)?;
        if changed != 1 {
            return Err(error(
                "Software updates subscription changed. Retry with the current project.",
            ));
        }
        Ok(NotificationOutcome::Swept)
    }
}

pub struct Follow {
    project: RuntimeProject,
    position: Position,
}

impl Follow {
    pub fn load(
        store: &DurableKernelStateStore,
        kernel: &str,
        project: RuntimeProject,
    ) -> Result<Self, DaemonError> {
        let saved: String = store.lock_connection("software_updates.progress")?.query_row(
            "SELECT metadata_value FROM durable_state_metadata WHERE owner_id=?1 AND metadata_key=?2",
            params![project.owner_user_id(), key(&identity(kernel, &project))],
            |row| row.get(0),
        ).map_err(sql)?;
        Ok(Self {
            project,
            position: decode(&saved)?,
        })
    }

    pub fn next_hour(&self) -> u64 {
        self.position.next_hour
    }

    pub fn needs_refresh(&self) -> bool {
        self.position.warnings.is_none() || self.position.delay != Delay::None
    }

    pub fn needs(&self, file: &ArchiveFile) -> bool {
        file.hour() >= self.next_hour()
            && (file.completed_hour().is_some()
                || self.position.warnings.as_deref() != Some(file.checksum())
                || self.position.delay != Delay::None
                || file.hour() > self.next_hour())
    }

    fn save(
        &mut self,
        store: &DurableKernelStateStore,
        kernel: &str,
        after: Position,
    ) -> Result<(), DaemonError> {
        if after != self.position {
            store.notify(NotificationOperation::AdvanceSoftwareArchive(Advance {
                owner: self.project.owner_user_id().into(),
                source: identity(kernel, &self.project),
                before: self.position.clone(),
                after: after.clone(),
            }))?;
            self.position = after;
        }
        Ok(())
    }

    fn notice(
        &self,
        store: &DurableKernelStateStore,
        kernel: &str,
        reason: &str,
        message: &str,
    ) -> Result<(), DaemonError> {
        Update {
            security: true,
            key: format!(
                "archive:{reason}:{}:{}",
                self.position.started_ms,
                self.next_hour()
            ),
            message: message.into(),
        }
        .send(store, kernel, &self.project)
    }

    fn report_delay(
        &mut self,
        store: &DurableKernelStateStore,
        kernel: &str,
    ) -> Result<(), DaemonError> {
        if self.position.delay == Delay::Pending {
            self.notice(store, kernel, "delay", "Software updates were delayed. Check the project folder and delivery queue. We’ll retry automatically.")?;
            self.save(
                store,
                kernel,
                Position {
                    delay: Delay::Reported,
                    ..self.position.clone()
                },
            )?;
        }
        Ok(())
    }

    pub fn apply(
        &mut self,
        store: &DurableKernelStateStore,
        kernel: &str,
        file: &ArchiveFile,
        facts: &[Value],
    ) -> Result<(), DaemonError> {
        if !self.needs(file) {
            return Ok(());
        }
        let current = Self::load(store, kernel, self.project.clone())?;
        if current.position != self.position {
            return Err(error("Software updates subscription changed. Retrying."));
        }
        self.report_delay(store, kernel)?;
        if file.hour() > self.next_hour() {
            self.notice(store, kernel, "gap", "Older updates were missed. Check for security warnings from before the available history.")?;
            self.save(
                store,
                kernel,
                Position {
                    next_hour: file.hour(),
                    ..self.position.clone()
                },
            )?;
        }
        if !facts.is_empty() {
            if let Err(cause) = apply_batch(store, kernel, &self.project, facts) {
                if self.position.delay == Delay::None {
                    // A full outbox can also reject the notice. Keep it pending
                    // so it is delivered before retrying the affected file.
                    self.save(
                        store,
                        kernel,
                        Position {
                            delay: Delay::Pending,
                            ..self.position.clone()
                        },
                    )?;
                    self.report_delay(store, kernel)?;
                }
                return Err(cause);
            }
        }
        let mut after = self.position.clone();
        after.delay = Delay::None;
        if let Some(hour) = file.completed_hour() {
            after.next_hour = hour + 1;
        } else {
            after.warnings = Some(file.checksum().into());
        }
        self.save(store, kernel, after)
    }
}
