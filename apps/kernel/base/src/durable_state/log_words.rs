// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1968: the event log keeps every event for good, so what a person can delete must not be written there. A text
//! message and a call's summary live only in their own tables; the log keeps that they came, and when.
use std::borrow::Cow;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use super::{messages, person_inbox};

/// The payload as the log keeps it. The tables are written from the full one, in the same transaction.
pub fn without_words<'a>(kind: &str, payload_json: &'a str) -> Cow<'a, str> {
    let is_message = kind == messages::RECORD_MESSAGE;
    let is_delivery = kind == messages::UPDATE_MESSAGE_DELIVERY;
    let is_notice = kind == person_inbox::NOTICE || kind == person_inbox::REPLACE_NOTICE;
    if !is_message && !is_delivery && !is_notice {
        return Cow::Borrowed(payload_json);
    }
    let Ok(Value::Object(mut payload)) = serde_json::from_str(payload_json) else {
        return Cow::Borrowed(payload_json);
    };
    if is_message {
        payload.insert("body".into(), "".into());
        payload.insert("peer".into(), "".into());
        payload.insert("error_message".into(), Value::Null);
    } else if is_delivery {
        payload.insert("error_message".into(), Value::Null);
    } else {
        let starts = |field: &str, prefix: &str| {
            payload
                .get(field)
                .and_then(Value::as_str)
                .is_some_and(|value| value.starts_with(prefix))
        };
        if !starts("agent_id", person_inbox::SMS_NOTICE_PREFIX)
            && !starts("card_id", person_inbox::CALL_SUMMARY_NOTICE_PREFIX)
        {
            return Cow::Borrowed(payload_json);
        }
        payload.insert("title".into(), "".into());
        payload.insert("body".into(), Value::Null);
        payload.insert("link".into(), Value::Null);
        payload.remove(person_inbox::SEALED_BODY);
    }
    Cow::Owned(Value::Object(payload).to_string())
}

/// Takes the words out of what an older kernel wrote. It remembers how far it came, so that a start reads only what
/// is new, also after a time on an older kernel again.
pub fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_log_words (
            id INTEGER PRIMARY KEY CHECK (id = 1), cleaned_through INTEGER NOT NULL
        );",
    )?;
    let cleaned: i64 = connection
        .query_row(
            "SELECT cleaned_through FROM durable_log_words WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let newest: i64 = connection.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM durable_state_events",
        [],
        |row| row.get(0),
    )?;
    if newest <= cleaned {
        return Ok(());
    }
    let transaction = connection.unchecked_transaction()?;
    let changed = super::overwriting_deleted(&transaction, || {
        let mut changed = 0_usize;
        for kind in [
            messages::RECORD_MESSAGE,
            person_inbox::NOTICE,
            person_inbox::REPLACE_NOTICE,
        ] {
            let written = transaction
                .prepare(
                    "SELECT sequence, payload_json FROM durable_state_events
                     WHERE kind = ?1 AND sequence > ?2",
                )?
                .query_map(params![kind, cleaned], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (sequence, payload) in written {
                if let Cow::Owned(kept) = without_words(kind, &payload) {
                    if kept != payload {
                        changed += transaction.execute(
                            "UPDATE durable_state_events SET payload_json = ?1 WHERE sequence = ?2",
                            params![kept, sequence],
                        )?;
                    }
                }
            }
        }
        transaction.execute(
            "INSERT INTO durable_log_words (id, cleaned_through) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET cleaned_through = excluded.cleaned_through",
            params![newest],
        )?;
        Ok(changed)
    })?;
    transaction.commit()?;
    if changed > 0 {
        // Startup can continue if a reader delays this checkpoint. The helper
        // logs the failure. Explicit deletion still reports it to the caller.
        let _ = super::empty_write_ahead_log(connection);
    }
    Ok(())
}
