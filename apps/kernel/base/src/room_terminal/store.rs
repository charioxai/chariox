//! What a kernel restart keeps of a terminal: its metadata and scrollback.
mod writer;
pub use writer::PendingWrite;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::types::{RoomTerminalOutcome, TerminalActor, TerminalScope};
use crate::error::DaemonError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalRecord {
    pub terminal_id: String,
    #[serde(flatten)]
    pub scope: TerminalScope,
    pub title: String,
    pub program: String,
    pub working_directory: String,
    pub cols: u16,
    pub rows: u16,
    pub opened_by: TerminalActor,
    /// The program the terminal was opened with instead of a login shell.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub user_interacted: bool,
    pub created_at_ms: u64,
    /// `None` while the terminal ran when the record was written.
    pub ended: Option<RoomTerminalOutcome>,
    /// When it ended (Unix ms), so an ended terminal is removed on time even after a restart.
    /// Absent in records written before this field: recovery takes the file's own write time.
    #[serde(default)]
    pub ended_at_ms: Option<u64>,
    pub scrollback_text: String,
    pub screen_text: String,
}

pub struct RecoveryReport {
    pub records: Vec<TerminalRecord>,
    pub skipped_files: usize,
    pub root_unreadable: bool,
    pub skipped_keys: std::collections::BTreeSet<String>,
}

impl RecoveryReport {
    pub fn is_degraded(&self) -> bool {
        self.root_unreadable || self.skipped_files > 0
    }
}

pub struct TerminalStore {
    root: PathBuf,
    writer: std::sync::Arc<writer::Writer>,
}

impl TerminalStore {
    pub fn new(root: PathBuf) -> Result<Self, DaemonError> {
        let writer = writer::Writer::new(root.clone())?;
        Ok(Self { root, writer })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_writer(
        &self,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> PendingWrite {
        self.writer
            .submit(writer::Operation::Pause { entered, release }, false)
            .unwrap()
    }

    pub fn enqueue_save(&self, record: &TerminalRecord) -> Result<PendingWrite, DaemonError> {
        let body = serde_json::to_vec(record).map_err(|error| DaemonError::LocalTransport {
            operation: "save room terminal",
            message: error.to_string(),
        })?;
        self.writer.submit(
            writer::Operation::Save {
                id: record.terminal_id.clone(),
                body,
            },
            false,
        )
    }

    pub fn save(&self, record: &TerminalRecord) -> Result<(), DaemonError> {
        self.enqueue_save(record)?.wait()
    }

    pub fn remove(&self, terminal_id: &str) -> Result<(), DaemonError> {
        self.writer
            .submit(
                writer::Operation::Remove {
                    id: terminal_id.into(),
                },
                true,
            )?
            .wait()
    }

    /// Every stored record; a record that ran when the kernel stopped is
    /// rewritten as ended by the restart, unless a hot reload handed it over.
    /// Any unreadable file, blocked save, or non-directory root is logged once,
    /// left untouched on disk, and skipped so startup continues with healthy records.
    pub fn recover_resilient(
        &self,
        handed_over: &std::collections::BTreeSet<String>,
        closed_ids: &std::collections::BTreeSet<String>,
        ended_scopes: &std::collections::BTreeSet<TerminalScope>,
        logged: &mut std::collections::BTreeSet<String>,
    ) -> RecoveryReport {
        let mut skipped_keys = std::collections::BTreeSet::new();
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                logged.clear();
                return RecoveryReport {
                    records: Vec::new(),
                    skipped_files: 0,
                    root_unreadable: false,
                    skipped_keys,
                };
            }
            Err(error) => {
                let key = "__root__".to_owned();
                skipped_keys.insert(key.clone());
                if logged.insert(key) {
                    crate::logging::error_with_fields(
                        "room_terminal.recover",
                        "saved terminals folder could not be read; leaving it untouched on disk",
                        serde_json::json!({ "reason": error.kind().to_string() }),
                    );
                }
                logged.retain(|k| skipped_keys.contains(k));
                return RecoveryReport {
                    records: Vec::new(),
                    skipped_files: 0,
                    root_unreadable: true,
                    skipped_keys,
                };
            }
        };
        let mut records = Vec::new();
        let mut skipped_files = 0usize;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    skipped_files += 1;
                    let key = "__entry__".to_owned();
                    skipped_keys.insert(key.clone());
                    if logged.insert(key) {
                        crate::logging::error_with_fields(
                            "room_terminal.recover",
                            "saved terminal entry could not be read; skipped",
                            serde_json::json!({ "reason": error.kind().to_string() }),
                        );
                    }
                    continue;
                }
            };
            let path = entry.path();
            if path.extension() != Some(OsStr::new("json")) {
                continue;
            }
            let file_key = entry.file_name().to_string_lossy().into_owned();
            let is_file = match entry.file_type() {
                Ok(ft) => ft.is_file(),
                Err(error) => {
                    skipped_files += 1;
                    skipped_keys.insert(file_key.clone());
                    if logged.insert(file_key) {
                        crate::logging::error_with_fields(
                            "room_terminal.recover",
                            "saved terminal entry metadata could not be read; skipped",
                            serde_json::json!({ "reason": error.kind().to_string() }),
                        );
                    }
                    continue;
                }
            };
            if !is_file {
                continue;
            }
            let (mut record, migrated) = match read_for_recovery(&path) {
                Ok(record) => record,
                Err(reason) => {
                    skipped_files += 1;
                    skipped_keys.insert(file_key.clone());
                    if logged.insert(file_key) {
                        crate::logging::error_with_fields(
                            "room_terminal.recover",
                            "unreadable terminal record left untouched on disk",
                            serde_json::json!({ "reason": reason }),
                        );
                    }
                    continue;
                }
            };
            let is_live = handed_over.contains(&record.terminal_id);
            if !is_live && ended_scopes.contains(&record.scope) {
                if let Err(error) = self.remove(&record.terminal_id) {
                    skipped_files += 1;
                    skipped_keys.insert(file_key.clone());
                    if logged.insert(file_key) {
                        crate::logging::error_with_fields(
                            "room_terminal.recover",
                            "ended scope terminal record could not be removed; will retry",
                            serde_json::json!({ "reason": error.to_string() }),
                        );
                    }
                }
                continue;
            }
            if !is_live && closed_ids.contains(&record.terminal_id) {
                continue;
            }
            let ended_by_restart = record.ended.is_none() && !is_live;
            if ended_by_restart {
                record.ended = Some(RoomTerminalOutcome::KernelRestarted);
                record.ended_at_ms = Some(crate::session::unix_epoch_ms());
            }
            // An ended record from before `ended_at_ms` existed ended no later than its last write.
            let undated = record.ended.is_some() && record.ended_at_ms.is_none();
            if undated {
                record.ended_at_ms = Some(file_write_time_ms(&path));
            }
            if migrated || ended_by_restart || undated {
                if let Err(error) = self.save(&record) {
                    skipped_files += 1;
                    skipped_keys.insert(file_key.clone());
                    if logged.insert(file_key) {
                        crate::logging::error_with_fields(
                            "room_terminal.recover",
                            "terminal record update could not be saved; left untouched on disk",
                            serde_json::json!({ "reason": error.to_string() }),
                        );
                    }
                    continue;
                }
            }
            records.push(record);
        }
        logged.retain(|k| skipped_keys.contains(k));
        RecoveryReport {
            records,
            skipped_files,
            root_unreadable: false,
            skipped_keys,
        }
    }
}

fn file_write_time_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|age| u64::try_from(age.as_millis()).ok())
        .unwrap_or_else(crate::session::unix_epoch_ms)
}

fn read_for_recovery(path: &Path) -> Result<(TerminalRecord, bool), String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "invalid JSON at line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    // Write the scope through the normal atomic writer during startup so
    // subsequent reads use the same record type as newly created terminals.
    let migrated = value.as_object_mut().is_some_and(|fields| {
        if fields.contains_key("scope")
            || !fields
                .get("session_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| !id.is_empty())
        {
            return false;
        }
        fields.insert("scope".into(), "room".into());
        true
    });
    let record: TerminalRecord =
        serde_json::from_value(value).map_err(|_| "invalid terminal record fields".to_string())?;
    if path.file_stem().and_then(OsStr::to_str) != Some(record.terminal_id.as_str()) {
        return Err("terminal ID does not match its filename".into());
    }
    Ok((record, migrated))
}

fn open_private(path: &std::path::Path) -> std::io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        fs::File::create(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutover_recovers_and_rewrites_pre_l12_room_terminal() {
        let root = crate::test_support::TestWorktree::new("pre-l12-room-terminal");
        let path = root.path().join("term-old.json");
        let legacy = serde_json::json!({
            "terminal_id": "term-old",
            "session_id": "room-old",
            "title": "fixture terminal",
            "program": "sh",
            "working_directory": "/fixture",
            "cols": 80,
            "rows": 24,
            "opened_by": { "kind": "user" },
            "command": null,
            "user_interacted": true,
            "created_at_ms": 42,
            "ended": null,
            "scrollback_text": "fixture scrollback",
            "screen_text": "fixture screen"
        });
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let store = TerminalStore::new(root.path().to_path_buf()).unwrap();

        let records = store
            .recover_resilient(
                &Default::default(),
                &Default::default(),
                &Default::default(),
                &mut Default::default(),
            )
            .records;
        let [record] = records.as_slice() else {
            panic!("the pre-L12 terminal was not recovered");
        };
        assert_eq!(record.scope, TerminalScope::Room("room-old".into()));
        assert_eq!(record.ended, Some(RoomTerminalOutcome::KernelRestarted));
        assert_eq!(record.scrollback_text, "fixture scrollback");
        assert_eq!(record.screen_text, "fixture screen");

        let stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["scope"], "room");
        assert_eq!(stored["session_id"], "room-old");
        assert_eq!(stored["ended"]["reason"], "kernel_restarted");
        assert_eq!(
            store
                .recover_resilient(
                    &Default::default(),
                    &Default::default(),
                    &Default::default(),
                    &mut Default::default(),
                )
                .records
                .len(),
            1
        );
    }

    #[test]
    fn cutover_leaves_unreadable_terminal_untouched_in_place() {
        let root = crate::test_support::TestWorktree::new("unreadable-room-terminal");
        let path = root.path().join("term-bad.json");
        let body = b"{\"terminal_id\": \"term-bad\", broken";
        fs::write(&path, body).unwrap();

        let store = TerminalStore::new(root.path().to_path_buf()).unwrap();
        let report = store.recover_resilient(
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &mut Default::default(),
        );
        assert!(report.records.is_empty());
        assert_eq!(report.skipped_files, 1);
        assert!(!report.root_unreadable);
        assert_eq!(
            fs::read(&path).unwrap(),
            body,
            "unreadable terminal record must stay untouched in place"
        );
        assert!(!root.path().join("unreadable").exists());
    }
}
