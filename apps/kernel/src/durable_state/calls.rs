//! Row 1029: the phone's call history. One audit row per call, written as the call changes; no audio.
use rusqlite::{params, Connection, Transaction};

use super::{DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::local::{CallSnapshot, CallTranscriptLine};

/// An audit row is kept one year (design 1029, section 3).
pub(crate) const CALL_RETENTION_MS: u64 = 365 * 24 * 60 * 60 * 1000;

#[derive(Debug)]
pub(crate) struct CallWrite {
    call_id: String,
    started_at_ms: u64,
    snapshot_json: String,
    transcript_json: String,
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_calls (
            call_id TEXT PRIMARY KEY NOT NULL,
            started_at_ms INTEGER NOT NULL,
            snapshot_json TEXT NOT NULL,
            transcript_json TEXT NOT NULL DEFAULT '[]'
        );
        CREATE INDEX IF NOT EXISTS durable_calls_started ON durable_calls (started_at_ms);",
    )
}

impl DurableKernelStateStore {
    /// Stores a call's audit row and what was said on it (only the agent's calls have lines).
    pub(crate) fn save_call(
        &self,
        call: &CallSnapshot,
        lines: &[CallTranscriptLine],
    ) -> Result<(), DaemonError> {
        let snapshot_json = serde_json::to_string(call).map_err(|_| state_error())?;
        let transcript_json = serde_json::to_string(lines).map_err(|_| state_error())?;
        self.writer
            .execute(DurableWriteOperation::Call(CallWrite {
                call_id: call.call_id.clone(),
                started_at_ms: call.started_at_ms,
                snapshot_json,
                transcript_json,
            }))
            .map(|_| ())
    }

    /// Calls started before `before_ms` (all when `None`), newest first.
    pub(crate) fn call_history(
        &self,
        before_ms: Option<u64>,
        limit: u32,
    ) -> Result<Vec<CallSnapshot>, DaemonError> {
        let connection = self.lock_connection("calls.history")?;
        let mut statement = connection
            .prepare(
                "SELECT snapshot_json FROM durable_calls WHERE started_at_ms < ?1
                 ORDER BY started_at_ms DESC, call_id DESC LIMIT ?2",
            )
            .map_err(|_| state_error())?;
        let before = i64::try_from(before_ms.unwrap_or(u64::MAX)).unwrap_or(i64::MAX);
        let rows = statement
            .query_map(params![before, i64::from(limit)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|_| state_error())?;
        rows.map(|row| {
            let json = row.map_err(|_| state_error())?;
            serde_json::from_str(&json).map_err(|_| state_error())
        })
        .collect()
    }

    pub(crate) fn call(
        &self,
        call_id: &str,
    ) -> Result<Option<(CallSnapshot, Vec<CallTranscriptLine>)>, DaemonError> {
        let connection = self.lock_connection("calls.read")?;
        let json: Option<(String, String)> = connection
            .query_row(
                "SELECT snapshot_json, transcript_json FROM durable_calls WHERE call_id = ?1",
                params![call_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
            .map_err(|_| state_error())?;
        json.map(|(call, lines)| {
            Ok((
                serde_json::from_str(&call).map_err(|_| state_error())?,
                serde_json::from_str(&lines).map_err(|_| state_error())?,
            ))
        })
        .transpose()
    }
}

pub(super) fn apply(transaction: &Transaction<'_>, write: &CallWrite) -> rusqlite::Result<u64> {
    let started = i64::try_from(write.started_at_ms).unwrap_or(i64::MAX);
    // A delayed answer or transcript update must not reopen an ended call
    // and erase its final guidance. Later summaries still update ended rows.
    transaction.execute(
        "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json, transcript_json)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(call_id) DO UPDATE SET snapshot_json = excluded.snapshot_json,
             transcript_json = excluded.transcript_json
         WHERE json_extract(durable_calls.snapshot_json, '$.ended_at_ms') IS NULL
            OR json_extract(excluded.snapshot_json, '$.ended_at_ms') IS NOT NULL",
        params![
            write.call_id,
            started,
            write.snapshot_json,
            write.transcript_json
        ],
    )?;
    let oldest_kept =
        i64::try_from(write.started_at_ms.saturating_sub(CALL_RETENTION_MS)).unwrap_or(0);
    transaction.execute(
        "DELETE FROM durable_calls WHERE started_at_ms < ?1",
        params![oldest_kept],
    )?;
    Ok(0)
}

fn state_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "calls.durable_state",
        message: "The call history is unavailable; repair kernel durable state before retrying"
            .into(),
    }
}
