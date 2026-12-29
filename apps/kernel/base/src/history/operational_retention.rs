// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::atomic::Ordering;

#[cfg(any(test, feature = "test-support"))]
use rusqlite::params;

use crate::error::DaemonError;

#[cfg(any(test, feature = "test-support"))]
use super::unix_epoch_ms;
use super::OperationalHistoryStore;

const OPERATIONAL_HISTORY_WAL_CHECKPOINT_BYTES: u64 = 16 * 1024 * 1024;

impl OperationalHistoryStore {
    pub(super) fn checkpoint_large_wal(&self) -> Result<(), DaemonError> {
        self.appended_bytes_since_wal_check
            .store(0, Ordering::Release);
        if self.wal_size_bytes() > OPERATIONAL_HISTORY_WAL_CHECKPOINT_BYTES {
            self.checkpoint_without_blocking_appends()?;
        }
        Ok(())
    }

    pub(super) fn checkpoint_after_append(&self, bytes: u64) -> Result<(), DaemonError> {
        let pending = self
            .appended_bytes_since_wal_check
            .fetch_add(bytes, Ordering::AcqRel)
            .saturating_add(bytes);
        if pending >= super::OPERATIONAL_HISTORY_WAL_CHECK_INTERVAL_BYTES {
            self.checkpoint_large_wal()?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prune_events_before(
        &self,
        cutoff_timestamp_ms: u64,
        allow_unarchived_delete: bool,
    ) -> Result<usize, DaemonError> {
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock operational history store",
                    message: error.to_string(),
                })?;
        let mut session_statement = connection
            .prepare(
                "SELECT DISTINCT session_id
                 FROM history_events
                 WHERE timestamp_ms < ?1 AND session_id IS NOT NULL",
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "prepare operational history prune session scan",
                message: error.to_string(),
            })?;
        let session_ids = session_statement
            .query_map(params![cutoff_timestamp_ms as i64], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "scan operational history prune sessions",
                message: error.to_string(),
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "read operational history prune sessions",
                message: error.to_string(),
            })?;
        drop(session_statement);

        let deleted = if allow_unarchived_delete {
            connection
                .execute(
                    "DELETE FROM history_events WHERE timestamp_ms < ?1",
                    params![cutoff_timestamp_ms as i64],
                )
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "prune operational history events",
                    message: error.to_string(),
                })?
        } else {
            connection
                .execute(
                    "DELETE FROM history_events
                     WHERE timestamp_ms < ?1
                       AND event_id IN (
                         SELECT event_id
                         FROM history_archive_outbox
                         WHERE archived_at_ms IS NOT NULL
                       )",
                    params![cutoff_timestamp_ms as i64],
                )
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "prune archived operational history events",
                    message: error.to_string(),
                })?
        };
        self.rows_rewritten();
        let now = unix_epoch_ms();
        for session_id in session_ids {
            let remaining = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM history_events WHERE session_id = ?1 LIMIT 1)",
                    params![session_id.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.clone()),
                    operation: "check operational history after prune",
                    message: error.to_string(),
                })?;
            if remaining == 0 {
                connection
                    .execute(
                        "INSERT INTO history_session_markers (
                            session_id,
                            legacy_fallback_disabled_at_ms
                         ) VALUES (?1, ?2)
                         ON CONFLICT(session_id) DO UPDATE SET
                            legacy_fallback_disabled_at_ms = excluded.legacy_fallback_disabled_at_ms",
                        params![session_id.as_str(), now as i64],
                    )
                    .map_err(|error| DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.clone()),
                        operation: "mark legacy history fallback disabled",
                        message: error.to_string(),
                    })?;
            }
        }
        Ok(deleted)
    }

    fn checkpoint_without_blocking_appends(&self) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if crate::is_test_harness() {
            return self.checkpoint_wal();
        }
        if self
            .checkpoint_in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let store = self.clone();
        match std::thread::Builder::new()
            .name("chariox-history-checkpoint".to_string())
            .spawn(move || {
                if let Err(error) = store.checkpoint_wal() {
                    crate::logging::warn_with_fields(
                        "daemon.history",
                        "failed to checkpoint operational history",
                        serde_json::json!({
                            "path": store.path().display().to_string(),
                            "error": error.to_string(),
                        }),
                    );
                }
                store.checkpoint_in_progress.store(false, Ordering::Release);
            }) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.checkpoint_in_progress.store(false, Ordering::Release);
                Err(DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "spawn operational history checkpoint",
                    message: error.to_string(),
                })
            }
        }
    }

    fn checkpoint_wal(&self) -> Result<(), DaemonError> {
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock operational history store",
                    message: error.to_string(),
                })?;
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|error| history_retention_error("checkpoint operational history", error))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reclaim_disk_space(&self) -> Result<(), DaemonError> {
        let connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "lock operational history store",
                    message: error.to_string(),
                })?;
        let reclaimed = connection
            .execute_batch(
                "PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(|error| history_retention_error("reclaim operational history disk", error));
        // VACUUM may renumber the implicit row ids the cached ranges continue from, whether or
        // not it failed halfway, and an outline can have warmed a range since the last prune.
        self.rows_rewritten();
        reclaimed
    }

    fn wal_size_bytes(&self) -> u64 {
        database_file_size(&self.path().with_extension("db-wal"))
    }
}

fn database_file_size(path: &std::path::Path) -> u64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

fn history_retention_error(operation: &'static str, error: rusqlite::Error) -> DaemonError {
    DaemonError::SessionHistoryFailed {
        session_id: None,
        operation,
        message: error.to_string(),
    }
}
