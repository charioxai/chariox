//! A deleted text message leaves nothing of its words in the kernel's folder (row 1935).
//!
//! The words are kept in two tables only, `sms_messages` and the preview in `sms_threads`: the
//! event log gets each text without them, and an Inbox notice reads its preview from the text.
//! SQLite leaves deleted content in free pages, in the unused part of pages still in use and in
//! the write-ahead file, so a deletion empties those too.
use super::RECORD_MESSAGE;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use rusqlite::{
    params, types::Value, Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction,
};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

/// The newest format this kernel opens; a newer file is refused later and stays untouched.
const NEWEST_FORMAT: i32 = 1;
const READERS_WAIT: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);
const RETRIES: u32 = 60;
/// While the file is written anew: SQLite steps between two looks for a waiting write.
const STEPS_BETWEEN_LOOKS: i32 = 100;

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

/// The state files whose write-ahead file is being tried again; one thread does it for each.
static TRYING_AGAIN: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Empties the write-ahead file after a deletion and returns after the first try. A reader can
/// hold the file for a moment, so the tries go on; the next start empties it in any case.
pub(super) fn empty_write_ahead_file_soon(path: &Path) {
    let path = path.to_path_buf();
    let (tried, first_try) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("chariox-texts-forget".into())
        .spawn(move || {
            let emptied = try_to_empty_write_ahead_file(&path);
            let _ = tried.send(());
            if !emptied {
                keep_trying(&path);
            }
        });
    if spawned.is_ok() {
        let _ = crate::durable_state::await_writer_response(first_try);
    }
}

/// True also when the file is gone: then nothing is left to empty.
fn try_to_empty_write_ahead_file(path: &Path) -> bool {
    !path.exists()
        || matches!(
            open_existing(path).and_then(|connection| empty_write_ahead_file(&connection)),
            Ok(true)
        )
}

fn keep_trying(path: &Path) {
    let trying = || {
        TRYING_AGAIN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if !trying().insert(path.to_path_buf()) {
        // The thread that is at it tries once more after this deletion.
        return;
    }
    for attempt in 0..RETRIES {
        let pause = Duration::from_millis(100 << attempt.min(6));
        std::thread::sleep(pause.min(LONGEST_PAUSE));
        // Under the lock, so that a deletion that failed meanwhile either is covered by this
        // try or finds no thread at it and starts its own.
        let mut at_it = trying();
        if try_to_empty_write_ahead_file(path) {
            at_it.remove(path);
            return;
        }
    }
    trying().remove(path);
    crate::logging::warn_with_fields(
        "daemon.messages",
        "the write-ahead file is emptied at the next start, after a deleted text",
        serde_json::json!({ "tries": RETRIES }),
    );
}

/// Before the owning kernel opens its state: the words older versions wrote into the event log
/// and into notices are cleared, a step as small as the number of texts. What they left in free
/// and half-used pages goes later, with `finish_removing_left_words`. A failure never stops the
/// start; the next start tries again.
pub(in crate::durable_state) fn clear_words_left_by_older_versions(path: &Path) {
    if std::fs::metadata(path).map_or(true, |file| file.len() == 0) {
        return;
    }
    if let Err(error) = clear_left_words(path) {
        // SQLite's reason never quotes a row.
        crate::logging::warn_with_fields(
            "daemon.messages",
            "words of deleted texts are cleared at the next start",
            serde_json::json!({ "reason": error.to_string() }),
        );
    }
}

fn clear_left_words(path: &Path) -> rusqlite::Result<()> {
    let mut connection = open_existing(path)?;
    let format: i32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if format > NEWEST_FORMAT || !has_table(&connection, "sms_messages")? {
        return Ok(());
    }
    clear_known_copies(&mut connection)?;
    // A deletion just before the last stop may still be in the write-ahead file.
    let had_texts: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM durable_state_events WHERE kind = ?1)",
        [RECORD_MESSAGE],
        |row| row.get(0),
    )?;
    if had_texts {
        empty_write_ahead_file(&connection)?;
    }
    Ok(())
}

/// How one try to write the state file anew ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeftWords {
    /// Nothing is left of texts deleted under an older version.
    Gone,
    /// Another write came in; it went first and the file is as it was.
    GaveWay,
}

impl DurableKernelStateStore {
    /// Removes what older versions left of deleted texts in free and half-used pages. Only a new
    /// file is sure to be free of it, so the file is written anew, once, on a machine that had
    /// texts. The running kernel does this in the background; with `give_way` a write that
    /// comes in while the copy is built ends the try and goes first.
    pub(crate) fn finish_removing_left_words(
        &self,
        give_way: bool,
    ) -> Result<LeftWords, DaemonError> {
        let rewritten: bool = self
            .lock_connection("durable_state.messages.left_words")?
            .query_row("SELECT file_rewritten FROM sms_words_removed", [], |row| {
                row.get(0)
            })
            .map_err(|_| super::read_error("durable_state.messages.left_words"))?;
        if rewritten {
            return Ok(LeftWords::Gone);
        }
        require_room_for_a_copy(&self.path)?;
        if !self.rewrite_state_file(give_way)? {
            return Ok(LeftWords::GaveWay);
        }
        empty_write_ahead_file_soon(&self.path);
        Ok(LeftWords::Gone)
    }
}

/// SQLite copies the file into its temporary folder and back through the write-ahead file. A
/// full disk would stop everything else, so both places must have room to spare.
fn require_room_for_a_copy(path: &Path) -> Result<(), DaemonError> {
    let needed = std::fs::metadata(path).map_or(0, |file| file.len().saturating_mul(2));
    let temporary = ["SQLITE_TMPDIR", "TMPDIR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .chain(["/var/tmp", "/usr/tmp", "/tmp"].map(PathBuf::from))
        .find(|folder| folder.is_dir());
    let short = path
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .chain(temporary)
        .any(|folder| fs2::available_space(&folder).is_ok_and(|room| room < needed));
    if short {
        return Err(DaemonError::LocalTransport {
            operation: "durable_state.messages.left_words",
            message: "not enough free disk space to write the state file anew".into(),
        });
    }
    Ok(())
}

/// On the writer's connection: false when a waiting write ended the try. Nothing changes then.
pub(in crate::durable_state) fn rewrite_file(
    connection: &Connection,
    write_waits: Option<impl FnMut() -> bool + Send + 'static>,
) -> rusqlite::Result<bool> {
    connection.progress_handler(STEPS_BETWEEN_LOOKS, write_waits)?;
    let written = connection.execute_batch("VACUUM;");
    connection.progress_handler(0, None::<fn() -> bool>)?;
    match written {
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) => {
            return Ok(false)
        }
        written => written?,
    }
    connection.execute("UPDATE sms_words_removed SET file_rewritten = 1", [])?;
    Ok(true)
}

/// Clears the words older versions wrote into the event log and into notices, and notes that
/// the file still has to be written anew.
fn clear_known_copies(connection: &mut Connection) -> rusqlite::Result<()> {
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
    tx.commit()
}

fn has_table(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}
