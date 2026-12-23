//! A deleted text message leaves nothing of its words in the kernel's folder (row 1935).
//!
//! The words are kept in two tables only, `sms_messages` and the preview in `sms_threads`: the
//! event log gets each text without them, and an Inbox notice reads its preview from the text.
//! SQLite leaves deleted content in free pages, in the unused part of pages still in use and in
//! the write-ahead file, so a deletion empties those too.
use super::{DELETE_MESSAGE, DELETE_THREAD, RECORD_MESSAGE};
use crate::error::DaemonError;
use rusqlite::{params, types::Value, Connection, OpenFlags, OptionalExtension, Transaction};
use std::borrow::Cow;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

/// The newest format this kernel opens; a newer file is refused later and stays untouched.
const NEWEST_FORMAT: i32 = 1;
const READERS_WAIT: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
const RETRIES: u32 = 60;

/// Remembers whether the file still has to be written anew. A folder that already knows texts
/// starts with yes: an older version may have deleted some of them.
pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS sms_words_removed (
            id INTEGER PRIMARY KEY CHECK (id = 1), file_rewritten INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO sms_words_removed
         SELECT 1, NOT EXISTS(SELECT 1 FROM durable_state_events WHERE kind = 'messages.record');",
    )
}

/// What the event log keeps of an event: a text goes in without its words and number.
pub(in crate::durable_state) fn logged_payload<'a>(kind: &str, payload: &'a str) -> Cow<'a, str> {
    if kind != RECORD_MESSAGE {
        return Cow::Borrowed(payload);
    }
    let mut record: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
    // Anything that is not a text is refused in the same transaction and never reaches the log.
    let Some(fields) = record.as_object_mut() else {
        return Cow::Borrowed("{}");
    };
    fields.insert("body".into(), "".into());
    fields.insert("peer".into(), "".into());
    Cow::Owned(record.to_string())
}

/// Runs `change` so that everything it frees is overwritten with zeros.
pub(super) fn overwriting_freed_content(
    tx: &Transaction<'_>,
    change: impl FnOnce() -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    tx.execute_batch("PRAGMA secure_delete=ON;")?;
    let changed = change();
    // Other tables hold no such words; zeroing their freed pages would only cost writes.
    let restored = tx.execute_batch("PRAGMA secure_delete=OFF;");
    changed.and(restored)
}

/// Writes the texts that stay into fresh pages. Zeroing deleted content alone is not enough:
/// when SQLite spreads rows over other pages, a copy can stay in the unused part of the old one.
pub(super) fn rewrite_remaining_texts(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    for (table, order) in [("sms_messages", "seq"), ("sms_threads", "thread_id")] {
        let (columns, rows) = {
            let mut read = tx.prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))?;
            let columns = read.column_count();
            let rows = read
                .query_map([], |row| (0..columns).map(|at| row.get(at)).collect())?
                .collect::<rusqlite::Result<Vec<Vec<Value>>>>()?;
            (columns, rows)
        };
        tx.execute(&format!("DELETE FROM {table}"), [])?;
        let places = vec!["?"; columns].join(",");
        let mut write = tx.prepare(&format!("INSERT INTO {table} VALUES ({places})"))?;
        for row in rows {
            write.execute(rusqlite::params_from_iter(row))?;
        }
    }
    Ok(())
}

/// The preview of the newest unread text of a thread, for its Inbox notice.
pub(in crate::durable_state) fn unread_preview(
    connection: &Connection,
    owner_user_id: &str,
    thread_id: &str,
) -> rusqlite::Result<Option<String>> {
    connection
        .query_row(
            "SELECT body FROM sms_messages
             WHERE owner_user_id = ?1 AND thread_id = ?2
               AND direction = 'inbound' AND read_at_ms IS NULL
             ORDER BY timestamp_ms DESC, seq DESC LIMIT 1",
            params![owner_user_id, thread_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map(|body| body.map(|body| super::preview_snippet(&body)))
}

fn open_existing(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(READERS_WAIT)?;
    Ok(connection)
}

/// Moves the write-ahead file into the database and cuts it to nothing. False: a reader held it.
fn empty_write_ahead_file(connection: &Connection) -> rusqlite::Result<bool> {
    connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok(row.get::<_, i64>(0)? == 0)
    })
}

/// Empties the write-ahead file after a deletion and returns after the first try. A reader can
/// hold the file for a moment, so the tries go on; the next start empties it in any case.
pub(super) fn empty_write_ahead_file_soon(path: &Path) {
    let path = path.to_path_buf();
    let (tried, first_try) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("chariox-texts-forget".into())
        .spawn(move || {
            for attempt in 0..RETRIES {
                if attempt > 0 {
                    let pause = Duration::from_millis(100 << attempt.min(6));
                    std::thread::sleep(pause.min(LONGEST_PAUSE));
                }
                if !path.exists() {
                    return;
                }
                let emptied =
                    open_existing(&path).and_then(|connection| empty_write_ahead_file(&connection));
                let _ = tried.send(());
                if matches!(emptied, Ok(true)) {
                    return;
                }
            }
            crate::logging::warn_with_fields(
                "daemon.messages",
                "the write-ahead file is emptied at the next start, after a deleted text",
                serde_json::json!({ "tries": RETRIES }),
            );
        });
    if spawned.is_ok() {
        let _ = crate::durable_state::await_writer_response(first_try);
    }
}

/// Before the owning kernel opens its state: words that older versions left behind leave the
/// file, once. A failure never stops the start; the next start tries again.
pub(in crate::durable_state) fn remove_words_left_by_older_versions(path: &Path) {
    if std::fs::metadata(path).map_or(true, |file| file.len() == 0) {
        return;
    }
    if let Err(reason) = remove_left_words(path) {
        // The reason comes from SQLite or from us and never quotes a row.
        crate::logging::warn_with_fields(
            "daemon.messages",
            "words of deleted texts are removed at the next start",
            serde_json::json!({ "reason": reason.to_string() }),
        );
    }
}

fn remove_left_words(path: &Path) -> Result<(), DaemonError> {
    let failed = |error: rusqlite::Error| DaemonError::LocalTransport {
        operation: "durable_state.messages.remove_left_words",
        message: error.to_string(),
    };
    let mut connection = open_existing(path).map_err(failed)?;
    let format: i32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(failed)?;
    if format > NEWEST_FORMAT || !has_table(&connection, "sms_messages").map_err(failed)? {
        return Ok(());
    }
    if !clear_known_copies(&mut connection).map_err(failed)? {
        // Nothing old is left. A deletion just before the last stop may still be in this file.
        if any_event(&connection, &[DELETE_MESSAGE, DELETE_THREAD]).map_err(failed)? {
            empty_write_ahead_file(&connection).map_err(failed)?;
        }
        return Ok(());
    }
    // Free pages and the unused part of pages only go with a new file; SQLite needs the room of
    // the file twice for a moment, and a full disk would stop everything else.
    let room = path
        .parent()
        .and_then(|folder| fs2::available_space(folder).ok());
    let needed = std::fs::metadata(path).map_or(0, |file| file.len().saturating_mul(2));
    if room.is_some_and(|room| room < needed) {
        return Err(DaemonError::LocalTransport {
            operation: "durable_state.messages.remove_left_words",
            message: "not enough free disk space to rewrite the file".into(),
        });
    }
    connection.execute_batch("VACUUM;").map_err(failed)?;
    if !empty_write_ahead_file(&connection).map_err(failed)? {
        return Err(DaemonError::LocalTransport {
            operation: "durable_state.messages.remove_left_words",
            message: "another reader holds the write-ahead file".into(),
        });
    }
    connection
        .execute("UPDATE sms_words_removed SET file_rewritten = 1", [])
        .map_err(failed)?;
    Ok(())
}

/// Clears the words older versions wrote into the event log and into notices. True: the file
/// still has to be written anew, also when an earlier start did not get that far.
fn clear_known_copies(connection: &mut Connection) -> rusqlite::Result<bool> {
    let tx = connection.transaction()?;
    initialize(&tx)?;
    let mut cleared = tx.execute(
        "UPDATE durable_state_events
         SET payload_json = json_set(payload_json, '$.body', '', '$.peer', '')
         WHERE kind = ?1 AND json_valid(payload_json)
           AND (json_extract(payload_json, '$.body') <> ''
                OR json_extract(payload_json, '$.peer') <> '')",
        [RECORD_MESSAGE],
    )?;
    cleared += super::super::person_inbox::clear_text_previews(&tx)?;
    if cleared > 0 {
        tx.execute("UPDATE sms_words_removed SET file_rewritten = 0", [])?;
    }
    let rewritten: bool =
        tx.query_row("SELECT file_rewritten FROM sms_words_removed", [], |row| {
            row.get(0)
        })?;
    tx.commit()?;
    Ok(!rewritten)
}

fn has_table(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn any_event(connection: &Connection, kinds: &[&str]) -> rusqlite::Result<bool> {
    for kind in kinds {
        if connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM durable_state_events WHERE kind = ?1)",
            [kind],
            |row| row.get(0),
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}
