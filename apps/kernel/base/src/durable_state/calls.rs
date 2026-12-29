// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1029: the phone's call history. One audit row per call, written as the call changes; no audio.
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{person_inbox, text_lock, DurableKernelStateStore, DurableWriteOperation};
use crate::error::DaemonError;
use crate::local::{CallEndCause, CallSnapshot, CallTranscriptLine};

#[derive(Debug)]
pub enum CallWrite {
    Save {
        call_id: String,
        started_at_ms: u64,
        snapshot_json: String,
        /// The code of `CallSnapshot::end_cause`: programs before Local 1114 refuse a snapshot that holds one.
        end_cause: Option<&'static str>,
        transcript_json: String,
        /// Where the words are once there is a key for them; the two above are then without.
        sealed: Option<Box<text_lock::SealedCall>>,
        /// The call was read behind a closed Vault: what it could not carry stays as it is stored.
        keeps_words: bool,
    },
    MarkMissedSeen,
    MarkMissedHandledByIds {
        call_ids: Vec<String>,
    },
    /// Takes a call out of this file: its row, and the notices that say what it was about.
    Delete {
        call_id: String,
        /// The missed call's cards.
        notice_ids: Vec<String>,
    },
    /// Writes with this key from now on and locks what is still readable.
    Lock {
        public_key: String,
    },
    /// After the commit the file is written anew, when that is due.
    Rewrite,
}

pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_calls (
            call_id TEXT PRIMARY KEY NOT NULL,
            started_at_ms INTEGER NOT NULL,
            snapshot_json TEXT NOT NULL,
            transcript_json TEXT NOT NULL DEFAULT '[]',
            missed_handled INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS durable_calls_started ON durable_calls (started_at_ms);
        CREATE TABLE IF NOT EXISTS durable_deleted_calls (
            call_id TEXT PRIMARY KEY NOT NULL,
            started_at_ms INTEGER NOT NULL
        );",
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
    let has_sealed: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('durable_calls') WHERE name = 'sealed_json')",
        [],
        |row| row.get(0),
    )?;
    if !has_sealed {
        connection.execute("ALTER TABLE durable_calls ADD COLUMN sealed_json TEXT", [])?;
    }
    let has_end_cause: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('durable_calls') WHERE name = 'end_cause')",
        [],
        |row| row.get(0),
    )?;
    if !has_end_cause {
        // Trials of v0.1.3 kept the cause in the snapshot, which v0.1.2 cannot read: it moves with the new column.
        super::overwriting_deleted(connection, || {
            connection.execute_batch(
                "SAVEPOINT call_end_cause;
                 ALTER TABLE durable_calls ADD COLUMN end_cause TEXT;
                 UPDATE durable_calls
                    SET end_cause = json_extract(snapshot_json, '$.end_cause'),
                        snapshot_json = json_remove(snapshot_json, '$.end_cause')
                  WHERE CASE WHEN json_valid(snapshot_json)
                             THEN json_type(snapshot_json, '$.end_cause') END = 'text';
                 RELEASE call_end_cause;",
            )
        })?;
    }
    Ok(())
}

impl DurableKernelStateStore {
    /// Stores a call's audit row and what was said on it (only the agent's calls have lines).
    pub fn save_call(
        &self,
        call: &CallSnapshot,
        lines: &[CallTranscriptLine],
    ) -> Result<(), DaemonError> {
        let (mut call, mut lines) = (call.clone(), lines.to_vec());
        let keeps_words = call.text_locked.take().is_some();
        let sealed = match self.text_lock.public_key() {
            Some(key) => Some(Box::new(text_lock::seal_call(&key, &mut call, &mut lines)?)),
            None => None,
        };
        let end_cause = call.end_cause.take().map(CallEndCause::code);
        let snapshot_json = serde_json::to_string(&call).map_err(|_| state_error())?;
        let transcript_json = serde_json::to_string(&lines).map_err(|_| state_error())?;
        self.writer
            .execute(DurableWriteOperation::Call(CallWrite::Save {
                call_id: call.call_id.clone(),
                started_at_ms: call.started_at_ms,
                snapshot_json,
                end_cause,
                transcript_json,
                sealed,
                keeps_words,
            }))
            .map(|_| ())
    }

    /// Marks every missed call seen on this phone (Phone Recents opened on any machine; row 1225).
    pub fn mark_missed_calls_seen(&self) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::Call(CallWrite::MarkMissedSeen))
            .map(|_| ())
    }

    /// Marks missed calls from `number` handled (e.g. called back on any machine) and returns
    /// their call ids so matching Phone Inbox cards can be cleared too.
    pub fn mark_missed_calls_handled_for_number(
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

    /// Deletes a call for good. A summary its agent writes later does not bring it back.
    pub fn delete_call(&self, call_id: &str, notice_ids: Vec<String>) -> Result<(), DaemonError> {
        self.writer
            .execute(DurableWriteOperation::Call(CallWrite::Delete {
                call_id: call_id.to_string(),
                notice_ids,
            }))
            .map(|_| ())
    }

    pub fn call_was_deleted(&self, call_id: &str) -> Result<bool, DaemonError> {
        self.lock_connection("calls.was_deleted")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM durable_deleted_calls WHERE call_id = ?1)",
                params![call_id],
                |row| row.get(0),
            )
            .map_err(|_| state_error())
    }

    /// How many deleted calls are remembered; it changes with each deletion.
    pub fn deleted_call_count(&self) -> Result<u32, DaemonError> {
        let count: i64 = self
            .lock_connection("calls.deleted_count")?
            .query_row("SELECT COUNT(*) FROM durable_deleted_calls", [], |row| {
                row.get(0)
            })
            .map_err(|_| state_error())?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
    }

    /// Number of unhandled missed incoming calls on this phone (for Phone icon badge; row 1225).
    pub fn unseen_missed_call_count(&self) -> Result<u32, DaemonError> {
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
    pub fn call_history(
        &self,
        before_ms: Option<u64>,
        limit: u32,
    ) -> Result<Vec<CallSnapshot>, DaemonError> {
        let before = i64::try_from(before_ms.unwrap_or(u64::MAX)).unwrap_or(i64::MAX);
        // The Vault is asked after the database is free again.
        let rows = {
            let connection = self.lock_connection("calls.history")?;
            let mut statement = connection
                .prepare(
                    "SELECT snapshot_json, end_cause, sealed_json FROM durable_calls WHERE started_at_ms < ?1
                     ORDER BY started_at_ms DESC, call_id DESC LIMIT ?2",
                )
                .map_err(|_| state_error())?;
            let rows = statement
                .query_map(params![before, i64::from(limit)], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })
                .map_err(|_| state_error())?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|_| state_error())?;
            rows
        };
        let mut opener = self.text_lock.opener();
        rows.into_iter()
            .map(|(json, end_cause, sealed)| {
                let mut call = stored_call(&json, end_cause)?;
                if let Some(sealed) = stored_words(sealed)? {
                    sealed.open_into(&mut opener, &mut call, None);
                }
                Ok(call)
            })
            .collect()
    }

    pub fn call(
        &self,
        call_id: &str,
    ) -> Result<Option<(CallSnapshot, Vec<CallTranscriptLine>)>, DaemonError> {
        let stored: Option<(String, Option<String>, String, Option<String>)> = self
            .lock_connection("calls.read")?
            .query_row(
                "SELECT snapshot_json, end_cause, transcript_json, sealed_json FROM durable_calls
                 WHERE call_id = ?1",
                params![call_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|_| state_error())?;
        let Some((call, end_cause, lines, sealed)) = stored else {
            return Ok(None);
        };
        let mut call = stored_call(&call, end_cause)?;
        let mut lines = serde_json::from_str(&lines).map_err(|_| state_error())?;
        if let Some(sealed) = stored_words(sealed)? {
            sealed.open_into(&mut self.text_lock.opener(), &mut call, Some(&mut lines));
        }
        Ok(Some((call, lines)))
    }
}

/// The snapshot with its cause from the column; a word that this program does not know gives none.
fn stored_call(json: &str, end_cause: Option<String>) -> Result<CallSnapshot, DaemonError> {
    let mut call: CallSnapshot = serde_json::from_str(json).map_err(|_| state_error())?;
    let stored = end_cause.and_then(|code| {
        CallEndCause::ALL
            .into_iter()
            .find(|cause| cause.code() == code)
    });
    call.end_cause = stored.or(call.end_cause);
    Ok(call)
}

fn stored_words(json: Option<String>) -> Result<Option<text_lock::SealedCall>, DaemonError> {
    json.map(|json| serde_json::from_str(&json).map_err(|_| state_error()))
        .transpose()
}

/// Every version of a call's row is overwritten with zeros once it is replaced or deleted, so that nothing of a
/// deleted call can be read back from the file's free space.
pub fn apply(transaction: &Transaction<'_>, write: &CallWrite) -> rusqlite::Result<u64> {
    super::overwriting_deleted(transaction, || apply_write(transaction, write))
}

/// Finds what is left to forget of a deleted call and remembers only its id.
fn delete(
    transaction: &Transaction<'_>,
    call_id: &str,
    notice_ids: &[String],
) -> rusqlite::Result<()> {
    let stored: Option<(i64, String)> = transaction
        .query_row(
            "SELECT started_at_ms, snapshot_json FROM durable_calls WHERE call_id = ?1",
            params![call_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((started_at_ms, snapshot)) = stored else {
        return Ok(());
    };
    transaction.execute(
        "INSERT OR IGNORE INTO durable_deleted_calls (call_id, started_at_ms) VALUES (?1, ?2)",
        params![call_id, started_at_ms],
    )?;
    transaction.execute(
        "DELETE FROM durable_calls WHERE call_id = ?1",
        params![call_id],
    )?;
    let call: Option<CallSnapshot> = serde_json::from_str(&snapshot).ok();
    let summary = call.as_ref().and_then(|call| {
        let summary = call.audit.summary.as_deref()?.trim();
        Some((call.ended_at_ms?, summary)).filter(|(_, summary)| !summary.is_empty())
    });
    person_inbox::forget_call_notices(transaction, call_id, notice_ids, summary)
}

fn apply_write(transaction: &Transaction<'_>, write: &CallWrite) -> rusqlite::Result<u64> {
    match write {
        CallWrite::Save {
            call_id,
            started_at_ms,
            snapshot_json,
            end_cause,
            transcript_json,
            sealed,
            keeps_words,
        } => {
            let started = i64::try_from(*started_at_ms).unwrap_or(i64::MAX);
            let deleted: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM durable_deleted_calls WHERE call_id = ?1)",
                params![call_id],
                |row| row.get(0),
            )?;
            if deleted {
                return Ok(0);
            }
            let sealed = match sealed {
                None => None,
                Some(sealed) => {
                    let mut sealed = serde_json::to_string(sealed.as_ref()).map_err(json_error)?;
                    let stored: Option<Option<String>> = match keeps_words {
                        false => None,
                        true => transaction
                            .query_row(
                                "SELECT sealed_json FROM durable_calls WHERE call_id = ?1",
                                params![call_id],
                                |row| row.get(0),
                            )
                            .optional()?,
                    };
                    if let Some(Some(stored)) = stored {
                        let given: text_lock::SealedCall =
                            serde_json::from_str(&sealed).map_err(json_error)?;
                        let stored = serde_json::from_str(&stored).map_err(json_error)?;
                        sealed = serde_json::to_string(&given.or(stored)).map_err(json_error)?;
                    }
                    Some(sealed)
                }
            };
            // A delayed answer or transcript update must not reopen an ended call
            // and erase its final guidance. Later summaries still update ended rows.
            transaction.execute(
                "INSERT INTO durable_calls (call_id, started_at_ms, snapshot_json, transcript_json, sealed_json, end_cause)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(call_id) DO UPDATE SET snapshot_json = excluded.snapshot_json,
                     transcript_json = excluded.transcript_json, sealed_json = excluded.sealed_json,
                     end_cause = excluded.end_cause
                 WHERE json_extract(durable_calls.snapshot_json, '$.ended_at_ms') IS NULL
                    OR json_extract(excluded.snapshot_json, '$.ended_at_ms') IS NOT NULL",
                params![call_id, started, snapshot_json, transcript_json, sealed, end_cause],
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
        CallWrite::Delete {
            call_id,
            notice_ids,
        } => delete(transaction, call_id, notice_ids)?,
        CallWrite::Rewrite => {}
        CallWrite::Lock { public_key } => {
            return text_lock::lock_stored(transaction, public_key);
        }
    }
    Ok(0)
}

fn json_error(error: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(error))
}

fn state_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "calls.durable_state",
        message: "The call history is unavailable; repair kernel durable state before retrying"
            .into(),
    }
}

#[cfg(test)]
mod end_cause_tests;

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
            text_locked: None,
            end_cause: None,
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

    /// Row 1802: nothing of a deleted call is left in the state file or its log, and its agent's late summary does
    /// not bring it back.
    #[test]
    fn a_deleted_call_leaves_no_words_in_the_file_and_does_not_come_back() {
        let dir = crate::test_support::TestWorktree::new("calls-delete");
        let path = dir.path().join("state.sqlite3");
        let store = DurableKernelStateStore::open(path.clone()).unwrap();
        let line = |seq: u64, text: &str| CallTranscriptLine {
            seq,
            speaker: crate::local::CallTranscriptSpeaker::Caller,
            text: text.into(),
            at_ms: 1_000 + seq,
            is_final: true,
        };
        let with_summary = |call_id: &str, ended_at_ms: u64, summary: &str| {
            let mut call = missed_call(call_id, "+49 170 555-0101", ended_at_ms - 20_000);
            call.audit.summary = Some(summary.into());
            call
        };
        let notice = |card_id: String, title: &str, body: &str, at_ms: u64| {
            store
                .record_person_notice(crate::durable_state::StoredNotice {
                    card_id,
                    owner_user_id: "owner".into(),
                    session_id: "room".into(),
                    agent_id: "call-agent".into(),
                    title: title.into(),
                    body: Some(body.into()),
                    link: None,
                    priority: Default::default(),
                    created_at_ms: at_ms,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                })
                .unwrap()
        };
        let summary_card = |call_id: &str| {
            format!(
                "{}{call_id}:1",
                crate::durable_state::CALL_SUMMARY_NOTICE_PREFIX
            )
        };
        let gone = with_summary("call-1", 1_900_000_000_000, "GONEWORDS summary");
        // The row is written again with each new line, so older versions of it are in the file's free space too.
        for count in 1..40 {
            let lines: Vec<_> = (0..count).map(|seq| line(seq, "GONEWORDS said")).collect();
            store.save_call(&gone, &lines).unwrap();
        }
        // Five notices within a minute fold the next one of an agent into another card; a call's summary never does.
        for index in 0..5 {
            notice(
                format!("notice_1900000000001_{index}"),
                "Something else",
                "KEPTWORDS notice",
                1_900_000_000_001,
            );
        }
        let body = "GONEWORDS summary\nYour guidance: GONEWORDS";
        let card = notice(
            summary_card("call-1"),
            "Call with Mia, 1 min",
            body,
            1_900_000_000_002,
        );
        assert_eq!(card.card_id, summary_card("call-1"));
        // An older kernel wrote the summary under an id without the call.
        store
            .replace_person_notice(crate::durable_state::StoredNotice {
                card_id: "missed-1".into(),
                ..card.clone()
            })
            .unwrap();
        store
            .append_event(
                "person_inbox.notice",
                Some("notice_1900000000900_ab".into()),
                serde_json::to_value(crate::durable_state::StoredNotice {
                    card_id: "notice_1900000000900_ab".into(),
                    ..card
                })
                .unwrap(),
            )
            .unwrap();
        // Another call with a similar id stays with its text and its notice.
        let kept = with_summary("call-10", 1_900_000_100_000, "KEPTWORDS summary");
        store
            .save_call(&kept, &[line(0, "KEPTWORDS said")])
            .unwrap();
        notice(
            summary_card("call-10"),
            "Call with Ben, 1 min",
            "KEPTWORDS summary",
            1_900_000_200_000,
        );

        assert_eq!(store.deleted_call_count().unwrap(), 0);
        store
            .delete_call("call-1", vec!["missed-1".into()])
            .unwrap();
        store
            .save_call(&gone, &[line(0, "GONEWORDS late")])
            .unwrap();

        assert!(store.call("call-1").unwrap().is_none());
        assert!(store.call_was_deleted("call-1").unwrap());
        assert!(!store.call_was_deleted("call-10").unwrap());
        assert_eq!(store.deleted_call_count().unwrap(), 1);
        let left = store.call_history(None, 10).unwrap();
        assert_eq!(left, vec![kept]);
        let cards = store
            .person_inbox_all_notices("owner", 1_900_000_200_001)
            .unwrap();
        assert_eq!(cards.len(), 6);
        assert!(cards
            .iter()
            .all(|card| card.body.as_deref().unwrap().starts_with("KEPTWORDS")));
        for file in ["state.sqlite3", "state.sqlite3-wal"] {
            let bytes = std::fs::read(dir.path().join(file)).unwrap();
            assert!(
                !bytes.windows(9).any(|part| part == b"GONEWORDS"),
                "{file} still holds words of the deleted call"
            );
        }
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.windows(9).any(|part| part == b"KEPTWORDS"));

        let later = with_summary("call-2", 1_900_000_000_000 + 366 * 86_400_000, "-");
        store.save_call(&later, &[]).unwrap();
        let (_, transcript) = store.call("call-10").unwrap().expect("keep the older call");
        assert_eq!(transcript[0].text, "KEPTWORDS said");
        assert!(store.call_was_deleted("call-1").unwrap());
        store
            .save_call(&gone, &[line(0, "GONEWORDS late")])
            .unwrap();
        assert!(store.call("call-1").unwrap().is_none());
    }
}
