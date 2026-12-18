//! Row 1029: the phone's call history. One audit row per call, written as the call changes; no audio.
use rusqlite::{params, Connection, Transaction};

use super::{DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::local::{CallSnapshot, CallTranscriptLine};

/// An audit row is kept one year (design 1029, section 3).
pub(crate) const CALL_RETENTION_MS: u64 = 365 * 24 * 60 * 60 * 1000;

#[derive(Debug)]
pub(crate) enum CallWrite {
    Save {
        call_id: String,
        started_at_ms: u64,
        snapshot_json: String,
        transcript_json: String,
    },
    MarkMissedSeen,
    MarkMissedHandledByIds {
        call_ids: Vec<String>,
    },
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_calls (
            call_id TEXT PRIMARY KEY NOT NULL,
            started_at_ms INTEGER NOT NULL,
            snapshot_json TEXT NOT NULL,
            transcript_json TEXT NOT NULL DEFAULT '[]',
            missed_handled INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS durable_calls_started ON durable_calls (started_at_ms);",
    )?;
    let has_missed_handled: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('durable_calls') WHERE name = 'missed_handled')",
        [],
        |row| row.get(0),
    )?;
    if !has_missed_handled {
        connection.execute(
            "ALTER TABLE durable_calls ADD COLUMN missed_handled INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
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
            .execute(DurableWriteOperation::Call(CallWrite::Save {
                call_id: call.call_id.clone(),
                started_at_ms: call.started_at_ms,
                snapshot_json,
                transcript_json,
            }))
            .map(|_| ())
    }

    /// Marks every missed call seen on this phone (Phone Recents opened on any machine; row 1225).
    pub(crate) fn mark_missed_calls_seen(&self) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::Call(CallWrite::MarkMissedSeen))
            .map(|_| ())
    }

    /// Marks missed calls from `number` handled (e.g. called back on any machine) and returns
    /// their call ids so matching Phone Inbox cards can be cleared too.
    pub(crate) fn mark_missed_calls_handled_for_number(
        &self,
        number: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let target_digits: String = number.chars().filter(|c| c.is_ascii_digit()).collect();
        if target_digits.is_empty() {
            return Ok(Vec::new());
        }
        let matching = {
            let connection = self.lock_connection("calls.missed_by_number")?;
            let mut stmt = connection
                .prepare(
                    "SELECT call_id, snapshot_json FROM durable_calls
                     WHERE missed_handled = 0
                       AND json_extract(snapshot_json, '$.direction') = 'incoming'
                       AND json_extract(snapshot_json, '$.state.phase') = 'ended'
                       AND json_extract(snapshot_json, '$.state.reason') = 'missed'",
                )
                .map_err(|_| state_error())?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| state_error())?;
            let mut ids = Vec::new();
            for row in rows {
                let (call_id, json) = row.map_err(|_| state_error())?;
                if let Ok(snap) = serde_json::from_str::<CallSnapshot>(&json) {
                    let digits: String = snap
                        .number
                        .as_deref()
                        .unwrap_or_default()
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    if !digits.is_empty() && digits == target_digits {
                        ids.push(call_id);
                    }
                }
            }
            ids
        };
        if !matching.is_empty() {
            self.writer
                .execute(DurableWriteOperation::Call(
                    CallWrite::MarkMissedHandledByIds {
                        call_ids: matching.clone(),
                    },
                ))
                .map(|_| ())?;
        }
        Ok(matching)
    }

    /// Number of unhandled missed incoming calls on this phone (for Phone icon badge; row 1225).
    pub(crate) fn unseen_missed_call_count(&self) -> Result<u32, DaemonError> {
        let connection = self.lock_connection("calls.missed_count")?;
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM durable_calls
                 WHERE missed_handled = 0
                   AND json_extract(snapshot_json, '$.direction') = 'incoming'
                   AND json_extract(snapshot_json, '$.state.phase') = 'ended'
                   AND json_extract(snapshot_json, '$.state.reason') = 'missed'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| state_error())?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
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
    match write {
        CallWrite::Save {
            call_id,
            started_at_ms,
            snapshot_json,
            transcript_json,
        } => {
            let started = i64::try_from(*started_at_ms).unwrap_or(i64::MAX);
            // A delayed answer or transcript update must not reopen an ended call
            // and erase its final guidance. Later summaries still update ended rows.
            transaction.execute(
                "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json, transcript_json)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(call_id) DO UPDATE SET snapshot_json = excluded.snapshot_json,
                     transcript_json = excluded.transcript_json
                 WHERE json_extract(durable_calls.snapshot_json, '$.ended_at_ms') IS NULL
                    OR json_extract(excluded.snapshot_json, '$.ended_at_ms') IS NOT NULL",
                params![call_id, started, snapshot_json, transcript_json],
            )?;
            let oldest_kept =
                i64::try_from(started_at_ms.saturating_sub(CALL_RETENTION_MS)).unwrap_or(0);
            transaction.execute(
                "DELETE FROM durable_calls WHERE started_at_ms < ?1",
                params![oldest_kept],
            )?;
        }
        CallWrite::MarkMissedSeen => {
            transaction.execute(
                "UPDATE durable_calls SET missed_handled = 1
                  WHERE missed_handled = 0
                    AND json_extract(snapshot_json, '$.direction') = 'incoming'
                    AND json_extract(snapshot_json, '$.state.phase') = 'ended'
                    AND json_extract(snapshot_json, '$.state.reason') = 'missed'",
                [],
            )?;
        }
        CallWrite::MarkMissedHandledByIds { call_ids } => {
            for call_id in call_ids {
                transaction.execute(
                    "UPDATE durable_calls SET missed_handled = 1 WHERE call_id = ?1",
                    params![call_id],
                )?;
            }
        }
    }
    Ok(0)
}

fn state_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "calls.durable_state",
        message: "The call history is unavailable; repair kernel durable state before retrying"
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{
        CallAudioRoute, CallAudit, CallDirection, CallEndReason, CallHandler, CallState,
        CallVoiceMode,
    };

    fn missed_call(call_id: &str, number: &str, started_at_ms: u64) -> CallSnapshot {
        CallSnapshot {
            call_id: call_id.into(),
            direction: CallDirection::Incoming,
            number: Some(number.into()),
            contact_name: None,
            state: CallState::Ended {
                reason: CallEndReason::Missed,
            },
            handler: CallHandler::None,
            audio: CallAudioRoute::default(),
            audio_owner: None,
            started_at_ms,
            answered_at_ms: None,
            ended_at_ms: Some(started_at_ms + 20_000),
            audit: CallAudit {
                handler_chosen_by: None,
                ended_by: None,
                instruction: None,
                voice_mode: CallVoiceMode::None,
                voice_services: Vec::new(),
                disclosure_played: false,
                tools_used: Vec::new(),
                summary: None,
                audio_kept: false,
                guidance: Vec::new(),
                voice_fallback: None,
                voice_timing: None,
                system_prompt_version: None,
            },
            agent_unavailable: None,
        }
    }

    #[test]
    fn missed_call_counts_clear_on_callback_and_mark_missed_seen() {
        let dir = crate::test_support::TestWorktree::new("calls-missed-count");
        let store = DurableKernelStateStore::open(dir.path().join("state.sqlite3")).unwrap();
        assert_eq!(store.unseen_missed_call_count().unwrap(), 0);
        store
            .save_call(&missed_call("call-1", "+49 170 555-0101", 100), &[])
            .unwrap();
        store
            .save_call(&missed_call("call-2", "+49 170 555-0202", 200), &[])
            .unwrap();
        assert_eq!(store.unseen_missed_call_count().unwrap(), 2);

        let cleared = store
            .mark_missed_calls_handled_for_number("+491705550101")
            .unwrap();
        assert_eq!(cleared, vec!["call-1".to_string()]);
        assert_eq!(store.unseen_missed_call_count().unwrap(), 1);

        store.mark_missed_calls_seen().unwrap();
        assert_eq!(store.unseen_missed_call_count().unwrap(), 0);
    }

    #[test]
    fn mark_missed_seen_does_not_suppress_ringing_call_that_later_ends_missed() {
        let dir = crate::test_support::TestWorktree::new("calls-ringing-then-missed");
        let store = DurableKernelStateStore::open(dir.path().join("state.sqlite3")).unwrap();
        let mut ringing = missed_call("call-ringing", "+49 170 555-0303", 300);
        ringing.state = CallState::RingingIn;
        ringing.ended_at_ms = None;
        store.save_call(&ringing, &[]).unwrap();
        assert_eq!(store.unseen_missed_call_count().unwrap(), 0);

        // Opening Recents while a live call is still ringing must not mark that call handled.
        store.mark_missed_calls_seen().unwrap();

        // When the ringing call ends unanswered, it must still increment unseen_missed_call_count.
        let ended_missed = missed_call("call-ringing", "+49 170 555-0303", 300);
        store.save_call(&ended_missed, &[]).unwrap();
        assert_eq!(store.unseen_missed_call_count().unwrap(), 1);
    }
}
