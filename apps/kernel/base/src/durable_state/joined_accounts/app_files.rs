// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Whether an App has something stored in files of its own (row 1900).
use chariox_app_runtime::worker_process::wasm::storage;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// Mail and Calendar make their database at their first start, and every account gets both
/// Apps. So an empty database is no data, and nobody is asked about it.
const DATABASES: [(&str, &str, &str); 2] = [
    (
        "com.chariox.mail",
        "mail.db",
        "SELECT EXISTS(SELECT 1 FROM accounts)",
    ),
    (
        "com.chariox.calendar",
        "calendar.sqlite",
        "SELECT EXISTS(SELECT 1 FROM events)
             OR EXISTS(SELECT 1 FROM calendars WHERE account IS NOT NULL)",
    ),
];

/// What cannot be read counts as something: then the person decides.
pub fn hold_something(database: &Path, app: &str, installation: &str) -> bool {
    let Ok(root) = storage::root(database) else {
        return true;
    };
    let data = root.join(storage::installation(installation)).join("data");
    let own = DATABASES.iter().find(|(id, ..)| *id == app);
    if let Some((_, file, question)) = own {
        if let Ok(true) = data.join(file).try_exists() {
            return ask(&data.join(file), question).unwrap_or(true);
        }
    }
    any_file(&data).unwrap_or_else(|error| error.kind() != std::io::ErrorKind::NotFound)
}

/// The App may be running, or may have been cut off while it wrote: SQLite then needs to
/// write its own notes beside the database, so it is not opened as read-only.
fn ask(file: &Path, question: &str) -> rusqlite::Result<bool> {
    // The folder may lie behind a link of the person's own; the App's file must not be one.
    let folder = file.parent().and_then(|folder| folder.canonicalize().ok());
    let file = folder
        .zip(file.file_name())
        .map(|(folder, name)| folder.join(name));
    let database = Connection::open_with_flags(
        file.ok_or(rusqlite::Error::InvalidQuery)?,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    database.busy_timeout(std::time::Duration::from_secs(2))?;
    database.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")?;
    database.query_row(question, [], |row| row.get(0))
}

fn any_file(folder: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if any_file(&entry.path())? {
                return Ok(true);
            }
        } else if !kind.is_file() || entry.metadata()?.len() > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tables as the App's own source makes them.
    fn schema<'a>(source: &'a str, before: &str) -> &'a str {
        let from = source.find(before).expect(before) + before.len();
        source[from..].split('`').next().unwrap()
    }

    #[test]
    fn row1900_a_mail_or_calendar_that_was_only_started_holds_nothing() {
        for (app, file, tables, something) in [
            (
                "com.chariox.mail",
                "mail.db",
                schema(
                    include_str!("../../../../../mail/runtime/db.mjs"),
                    "const SCHEMA_SQL = `",
                ),
                "INSERT INTO accounts(id, email, imap_config_json, smtp_config_json,
                     vault_account_label, created_at_ms)
                 VALUES('one', 'one@example.test', '{}', '{}', 'one', 1)",
            ),
            (
                "com.chariox.calendar",
                "calendar.sqlite",
                schema(
                    include_str!("../../../../../calendar/runtime/store.mjs"),
                    "this.db.exec(`",
                ),
                "INSERT INTO events(id, calendar, data, start, end) VALUES('one', 'local', '{}', 1, 2)",
            ),
            (
                "com.chariox.calendar",
                "calendar.sqlite",
                schema(
                    include_str!("../../../../../calendar/runtime/store.mjs"),
                    "this.db.exec(`",
                ),
                "INSERT INTO calendars VALUES('far', 'one@example.test', '{}', NULL)",
            ),
        ] {
            let root = crate::test_support::TestTempDir::new("row1900-app-files");
            let state = root.path().join("state.db");
            let data = storage::root(&state)
                .unwrap()
                .join(storage::installation("app"))
                .join("data");
            assert!(!hold_something(&state, app, "app"), "never started");
            std::fs::create_dir_all(&data).unwrap();
            let running = Connection::open(data.join(file)).unwrap();
            running.execute_batch(tables).unwrap();
            assert!(!hold_something(&state, app, "app"), "{app} only started");
            // Another App with the same file: its files say nothing the kernel understands.
            assert!(hold_something(&state, "com.example.other", "app"));
            running.execute_batch(something).unwrap();
            assert!(hold_something(&state, app, "app"), "{app} in use");
            drop(running);
            std::fs::write(data.join(file), "no database").unwrap();
            assert!(hold_something(&state, app, "app"), "{app} unreadable");
        }
    }
}
