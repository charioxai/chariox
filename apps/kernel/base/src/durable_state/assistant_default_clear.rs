// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2739: per-person durable timestamp of the newest decision to clear the default assistant.
//!
//! Stored independently of any assistant Room so deleting the cleared assistant (or all assistants
//! on this machine) still keeps the clear decision when another machine reconnects with an older
//! `default_since_ms`.

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

use super::DurableKernelStateStore;

const DEFAULT_CLEARED: &str = "assistant.default_cleared";

#[derive(Deserialize, Serialize)]
struct DefaultClearedRecord {
    person_id: String,
    cleared_at_ms: u64,
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS assistant_default_clears (
            person_id TEXT PRIMARY KEY,
            cleared_at_ms INTEGER NOT NULL
        );",
    )
}

/// Hands a person's clear decision over when the machine enrolls under a new owner id, keeping the
/// newer timestamp if both ids already recorded one.
pub fn enroll_owner_in(tx: &Transaction<'_>, old: &str, new: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO assistant_default_clears (person_id, cleared_at_ms)
         SELECT ?2, cleared_at_ms FROM assistant_default_clears WHERE person_id = ?1
         ON CONFLICT(person_id) DO UPDATE SET
             cleared_at_ms = MAX(assistant_default_clears.cleared_at_ms, excluded.cleared_at_ms)",
        params![old, new],
    )?;
    tx.execute(
        "DELETE FROM assistant_default_clears WHERE person_id = ?1 AND ?1 <> ?2",
        params![old, new],
    )?;
    Ok(())
}

fn checked_sqlite_timestamp(cleared_at_ms: u64) -> Result<i64, DaemonError> {
    i64::try_from(cleared_at_ms).map_err(|_| DaemonError::LocalTransport {
        operation: "assistant_default_clear",
        message: "default clear timestamp exceeds supported range".into(),
    })
}

pub fn apply_event(tx: &Transaction<'_>, kind: &str, payload: &str) -> rusqlite::Result<()> {
    if kind == DEFAULT_CLEARED {
        let entry: DefaultClearedRecord = serde_json::from_str(payload)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let cleared_at_ms = i64::try_from(entry.cleared_at_ms)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        tx.execute(
            "INSERT INTO assistant_default_clears (person_id, cleared_at_ms)
             VALUES (?1, ?2)
             ON CONFLICT(person_id) DO UPDATE SET
                 cleared_at_ms = MAX(assistant_default_clears.cleared_at_ms, excluded.cleared_at_ms)",
            params![entry.person_id, cleared_at_ms],
        )?;
    }
    Ok(())
}

impl DurableKernelStateStore {
    pub fn record_assistant_default_cleared_at_ms(
        &self,
        person_id: &str,
        cleared_at_ms: u64,
    ) -> Result<u64, DaemonError> {
        let _ = checked_sqlite_timestamp(cleared_at_ms)?;
        self.append_event(
            DEFAULT_CLEARED,
            Some(person_id.to_owned()),
            serde_json::json!(DefaultClearedRecord {
                person_id: person_id.to_owned(),
                cleared_at_ms,
            }),
        )?;
        Ok(self
            .assistant_default_cleared_at_ms(person_id)?
            .unwrap_or(cleared_at_ms))
    }

    pub fn assistant_default_cleared_at_ms(
        &self,
        person_id: &str,
    ) -> Result<Option<u64>, DaemonError> {
        let raw: Option<i64> = self
            .lock_connection("assistant_default_clear.read")?
            .query_row(
                "SELECT cleared_at_ms FROM assistant_default_clears WHERE person_id = ?1",
                params![person_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "assistant_default_clear.read",
                message: error.to_string(),
            })?;
        Ok(raw.and_then(|value| u64::try_from(value).ok()))
    }
}

#[cfg(test)]
mod tests {
    use super::DurableKernelStateStore;
    use crate::durable_state::owner_enrollment::OwnerEnrollment;

    #[test]
    fn default_clear_timestamp_is_monotonic_survives_restart_and_follows_enrollment() {
        let directory = crate::test_support::TestTempDir::new("assistant-default-clear");
        let path = directory.path().join("kernel.db");
        {
            let store = DurableKernelStateStore::open(path.clone()).unwrap();
            assert_eq!(
                store.assistant_default_cleared_at_ms("local").unwrap(),
                None
            );
            assert_eq!(
                store
                    .record_assistant_default_cleared_at_ms("local", 3_000)
                    .unwrap(),
                3_000
            );
            // An older synced clear never moves the stored timestamp backward.
            assert_eq!(
                store
                    .record_assistant_default_cleared_at_ms("local", 2_000)
                    .unwrap(),
                3_000
            );
            store
                .enroll_owner(OwnerEnrollment::new("local", "enrolled-person"))
                .unwrap();
            assert_eq!(
                store
                    .assistant_default_cleared_at_ms("enrolled-person")
                    .unwrap(),
                Some(3_000)
            );
            assert_eq!(
                store.assistant_default_cleared_at_ms("local").unwrap(),
                None
            );
        }
        let store = DurableKernelStateStore::open(path).unwrap();
        assert_eq!(
            store
                .assistant_default_cleared_at_ms("enrolled-person")
                .unwrap(),
            Some(3_000)
        );
        // Timestamps above i64::MAX must be refused instead of wrapping negative in SQLite.
        assert!(
            store
                .record_assistant_default_cleared_at_ms("enrolled-person", (i64::MAX as u64) + 1)
                .is_err(),
            "timestamps above i64::MAX must be refused"
        );
        assert_eq!(
            store
                .assistant_default_cleared_at_ms("enrolled-person")
                .unwrap(),
            Some(3_000),
            "rejected out-of-range timestamp must not alter stored clear"
        );
    }
}
