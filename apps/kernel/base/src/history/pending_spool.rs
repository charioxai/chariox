// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded durable pending spool (`<db_path>-pending`) and in-memory read overlay
//! for `OperationalHistoryStore` when `operational.db` is held by another writer.
//!
//! Normal path: zero spool file created, zero extra fsync, and readers pay a single
//! `AtomicBool::load(Acquire)` check (`has_pending`).
//!
//! Locked path: if a direct `BEGIN IMMEDIATE` write waits past
//! `OPERATIONAL_HISTORY_DIRECT_WRITE_WAIT`, the history writer switches to non-blocking
//! mode, appends encoded `HistoryEvent` lines (fsynced, mode `0600`) to
//! `<db_path>-pending`, mirrors them in `PendingHistoryOverlay` so every reader
//! sees them immediately, and drains them FIFO once the database unlocks.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::RwLock;
use std::time::Duration;

use crate::durable_state::storage_full;
use crate::error::DaemonError;

use super::{
    history_event_merge_key, searchable_metadata, HistoryEvent, OperationalHistoryWriteRecord,
};

/// How long a direct SQLite write waits before switching to the durable pending spool.
/// Brief kernel-internal contention (WAL checkpoint, purge chunk, leased cursor) finishes
/// well under 1 s; anything longer is sustained lock contention where waiting synchronously
/// would stall other Rooms or risk dropping prompts and replies.
pub const OPERATIONAL_HISTORY_DIRECT_WRITE_WAIT: Duration = Duration::from_secs(1);

/// Maximum on-disk size of `<db_path>-pending` before new messages are refused cleanly
/// so the sender keeps their draft instead of growing unbounded disk state.
pub const OPERATIONAL_HISTORY_PENDING_CAP_BYTES: u64 = 16 * 1024 * 1024;

/// Plain single-sentence refusal shown across page, phone, CLI, and agent messages
/// when neither `operational.db` nor its pending spool can save a message.
pub const HISTORY_BUSY_REFUSAL_MESSAGE: &str =
    "Conversation history is temporarily busy and could not save your message, so try sending it again in a moment.";

/// Suffix appended to `operational.db` for the pending spool file (matches `-wal`, `-shm`).
pub const PENDING_SPOOL_SUFFIX: &str = "-pending";
pub const PENDING_SPOOL_TMP_SUFFIX: &str = "-pending.tmp";
pub const PENDING_SPOOL_CORRUPT_PREFIX: &str = "-pending-corrupt.";

pub fn pending_spool_path(db_path: &Path) -> PathBuf {
    with_suffix(db_path, PENDING_SPOOL_SUFFIX)
}

pub fn pending_spool_tmp_path(db_path: &Path) -> PathBuf {
    with_suffix(db_path, PENDING_SPOOL_TMP_SUFFIX)
}

fn pending_spool_corrupt_path(db_path: &Path, now_ms: u64) -> PathBuf {
    with_suffix(db_path, &format!("{PENDING_SPOOL_CORRUPT_PREFIX}{now_ms}"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(path);
    os.push(suffix);
    PathBuf::from(os)
}

/// Companion-file check shared with provider confinement so sandboxed provider
/// processes can never read the pending spool, temp rewrite, or corrupt side file.
pub fn is_pending_companion_suffix(suffix: &str) -> bool {
    suffix == PENDING_SPOOL_SUFFIX
        || suffix == PENDING_SPOOL_TMP_SUFFIX
        || suffix.starts_with(PENDING_SPOOL_CORRUPT_PREFIX)
}

/// Result of loading `<db_path>-pending` on store open.
pub(crate) struct RecoveredPendingSpool {
    pub(crate) records: VecDeque<OperationalHistoryWriteRecord>,
    pub(crate) max_sequence: u64,
    pub(crate) bytes: u64,
}

/// Lock-free-checked in-memory mirror of uncommitted rows sitting in `<db_path>-pending`.
///
/// Readers check `has_pending` first (one `Acquire` load). Draining commits to SQLite
/// BEFORE calling `remove_committed`, so readers never see a gap; deduplication by
/// `event_id` ensures a reader straddling a commit sees every row exactly once.
#[derive(Debug)]
pub(crate) struct PendingHistoryOverlay {
    has_pending: AtomicBool,
    bytes: AtomicU64,
    cap_bytes: AtomicU64,
    events: RwLock<VecDeque<HistoryEvent>>,
}

impl Default for PendingHistoryOverlay {
    fn default() -> Self {
        Self {
            has_pending: AtomicBool::new(false),
            bytes: AtomicU64::new(0),
            cap_bytes: AtomicU64::new(OPERATIONAL_HISTORY_PENDING_CAP_BYTES),
            events: RwLock::new(VecDeque::new()),
        }
    }
}

impl PendingHistoryOverlay {
    pub(crate) fn from_recovered(events: Vec<HistoryEvent>, bytes: u64) -> Self {
        let has_pending = !events.is_empty();
        Self {
            has_pending: AtomicBool::new(has_pending),
            bytes: AtomicU64::new(bytes),
            cap_bytes: AtomicU64::new(OPERATIONAL_HISTORY_PENDING_CAP_BYTES),
            events: RwLock::new(VecDeque::from(events)),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        !self.has_pending.load(Ordering::Acquire)
    }

    pub(crate) fn pending_bytes(&self) -> u64 {
        self.bytes.load(Ordering::Acquire)
    }

    pub(crate) fn cap_bytes(&self) -> u64 {
        self.cap_bytes.load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_cap_bytes_for_test(&self, cap: u64) {
        self.cap_bytes.store(cap, Ordering::Release);
    }

    pub(crate) fn can_fit(&self, additional_bytes: u64) -> bool {
        self.pending_bytes().saturating_add(additional_bytes) <= self.cap_bytes()
    }

    pub(crate) fn push_events(
        &self,
        new_events: impl IntoIterator<Item = HistoryEvent>,
        total_bytes: u64,
    ) {
        let mut guard = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.extend(new_events);
        self.bytes.store(total_bytes, Ordering::Release);
        self.has_pending.store(!guard.is_empty(), Ordering::Release);
    }

    pub(crate) fn remove_committed_ids(
        &self,
        committed_ids: &HashSet<String>,
        remaining_bytes: u64,
    ) {
        if committed_ids.is_empty() {
            self.bytes.store(remaining_bytes, Ordering::Release);
            if remaining_bytes == 0 {
                let guard = self
                    .events
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.has_pending.store(!guard.is_empty(), Ordering::Release);
            }
            return;
        }
        let mut guard = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|event| !committed_ids.contains(&event.event_id));
        self.bytes.store(remaining_bytes, Ordering::Release);
        self.has_pending.store(!guard.is_empty(), Ordering::Release);
    }

    pub(crate) fn clear(&self) {
        let mut guard = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
        self.bytes.store(0, Ordering::Release);
        self.has_pending.store(false, Ordering::Release);
    }

    /// Immediately drops events belonging to a deleted/purging Room or agent from the
    /// read overlay so no reader sees them even before the writer compacts the spool file.
    pub(crate) fn purge_matching(&self, session_id: &str, agent_ids: &[String]) -> usize {
        if self.is_empty() {
            return 0;
        }
        let mut guard = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = guard.len();
        guard.retain(|event| !event_matches_purge(event, session_id, agent_ids));
        let removed = before.saturating_sub(guard.len());
        if guard.is_empty() {
            self.has_pending.store(false, Ordering::Release);
        }
        removed
    }

    pub(crate) fn snapshot_matching(
        &self,
        mut predicate: impl FnMut(&HistoryEvent) -> bool,
    ) -> Vec<HistoryEvent> {
        if self.is_empty() {
            return Vec::new();
        }
        let guard = self
            .events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .filter(|event| predicate(event))
            .cloned()
            .collect()
    }

    pub(crate) fn any_matching(&self, predicate: impl FnMut(&HistoryEvent) -> bool) -> bool {
        if self.is_empty() {
            return false;
        }
        let guard = self
            .events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.iter().any(predicate)
    }

    pub(crate) fn count_matching(&self, mut predicate: impl FnMut(&HistoryEvent) -> bool) -> u64 {
        if self.is_empty() {
            return 0;
        }
        let guard = self
            .events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.iter().filter(|event| predicate(event)).count() as u64
    }
}

pub(crate) fn event_matches_purge(
    event: &HistoryEvent,
    session_id: &str,
    agent_ids: &[String],
) -> bool {
    event.session_id.as_deref() == Some(session_id)
        || event
            .agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_ids.iter().any(|purged| purged == agent_id))
}

/// Merge `db_events` and `pending_events` in ascending `sequence` order, deduplicating
/// by `event_id` (DB row wins if both carry the same `event_id` during a commit straddle).
pub(crate) fn merge_events_asc(
    mut db_events: Vec<HistoryEvent>,
    pending_events: Vec<HistoryEvent>,
) -> Vec<HistoryEvent> {
    if pending_events.is_empty() {
        return db_events;
    }
    let mut seen: HashSet<String> = db_events
        .iter()
        .map(|event| event.event_id.clone())
        .collect();
    for event in pending_events {
        if seen.insert(event.event_id.clone()) {
            db_events.push(event);
        }
    }
    db_events.sort_by_key(|event| event.sequence);
    db_events
}

/// Encode a `HistoryEvent` into one newline-terminated NDJSON line.
pub(crate) fn encode_spool_line(record: &OperationalHistoryWriteRecord) -> Vec<u8> {
    let mut line = Vec::with_capacity(record.event_json.len() + 1);
    line.extend_from_slice(record.event_json.as_bytes());
    line.push(b'\n');
    line
}

pub(crate) fn record_from_event(
    event: HistoryEvent,
) -> Result<OperationalHistoryWriteRecord, String> {
    let event_json = serde_json::to_string(&event).map_err(|error| error.to_string())?;
    let metadata_text = searchable_metadata(&event);
    let merge_key = history_event_merge_key(&event).map(str::to_string);
    Ok(OperationalHistoryWriteRecord {
        event,
        event_json,
        metadata_text,
        merge_key,
    })
}

fn open_private_file(path: &Path, append: bool, truncate: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    if append {
        options.append(true);
    }
    if truncate {
        options.truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
}

/// Recover `<db_path>-pending` on store open.
///
/// - A cut-off final line (missing trailing `\n` or unparseable trailing partial write)
///   is dropped because it was never confirmed to a caller.
/// - Any other unreadable line is written aside to `<db_path>-pending-corrupt.<ts>`
///   (mode `0600`) and logged explicitly, never silently discarded.
/// - Any record matching `is_purged` is excluded immediately so deleted Rooms never return.
pub(crate) fn recover_pending_spool(
    db_path: &Path,
    mut is_purged: impl FnMut(&HistoryEvent) -> bool,
) -> Result<RecoveredPendingSpool, DaemonError> {
    let spool_path = pending_spool_path(db_path);
    let raw = match fs::read(&spool_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(RecoveredPendingSpool {
                records: VecDeque::new(),
                max_sequence: 0,
                bytes: 0,
            });
        }
        Err(error) => {
            return Err(DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "read operational history pending spool",
                message: error.to_string(),
            });
        }
    };

    if raw.is_empty() {
        let _ = fs::remove_file(&spool_path);
        return Ok(RecoveredPendingSpool {
            records: VecDeque::new(),
            max_sequence: 0,
            bytes: 0,
        });
    }

    let mut records = VecDeque::new();
    let mut seen_ids = HashSet::new();
    let mut corrupt_lines: Vec<Vec<u8>> = Vec::new();
    let mut dropped_truncated_tail = false;
    let mut filtered_purged = false;
    let mut max_sequence = 0_u64;

    let mut offset = 0;
    while offset < raw.len() {
        let remaining = &raw[offset..];
        let (line_bytes, has_newline, next_offset) =
            match remaining.iter().position(|&b| b == b'\n') {
                Some(nl) => (&remaining[..nl], true, offset + nl + 1),
                None => (remaining, false, raw.len()),
            };
        offset = next_offset;
        if line_bytes.is_empty() {
            continue;
        }
        match serde_json::from_slice::<HistoryEvent>(line_bytes) {
            Ok(event) => {
                if !has_newline {
                    // Without a trailing newline we cannot know the write was confirmed,
                    // though valid JSON means the event serialized cleanly; drop partial
                    // unconfirmed tail per crash-safety contract.
                    dropped_truncated_tail = true;
                    continue;
                }
                if is_purged(&event) {
                    filtered_purged = true;
                    continue;
                }
                max_sequence = max_sequence.max(event.sequence);
                if seen_ids.insert(event.event_id.clone()) {
                    let record = record_from_event(event).map_err(|message| {
                        DaemonError::SessionHistoryFailed {
                            session_id: None,
                            operation: "re-encode recovered pending history event",
                            message,
                        }
                    })?;
                    records.push_back(record);
                }
            }
            Err(_) => {
                if !has_newline {
                    dropped_truncated_tail = true;
                } else {
                    corrupt_lines.push(line_bytes.to_vec());
                }
            }
        }
    }

    if dropped_truncated_tail {
        crate::logging::warn_with_fields(
            "daemon.history_writer",
            "dropped truncated final line from operational history pending spool",
            serde_json::json!({
                "spool_path": spool_path.display().to_string(),
            }),
        );
    }

    if !corrupt_lines.is_empty() {
        let quarantine = pending_spool_corrupt_path(db_path, super::unix_epoch_ms());
        let mut out = Vec::new();
        for line in &corrupt_lines {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        match open_private_file(&quarantine, false, true).and_then(|mut file| {
            file.write_all(&out)?;
            file.sync_all()
        }) {
            Ok(()) => {
                sync_parent_dir(&quarantine);
                crate::logging::error_with_fields(
                    "daemon.history_writer",
                    "kept unreadable lines from operational history pending spool aside",
                    serde_json::json!({
                        "spool_path": spool_path.display().to_string(),
                        "quarantine_path": quarantine.display().to_string(),
                        "line_count": corrupt_lines.len(),
                    }),
                );
            }
            Err(error) => {
                crate::logging::error_with_fields(
                    "daemon.history_writer",
                    "failed to write corrupt pending spool quarantine file",
                    serde_json::json!({
                        "spool_path": spool_path.display().to_string(),
                        "quarantine_path": quarantine.display().to_string(),
                        "line_count": corrupt_lines.len(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    let bytes = if dropped_truncated_tail || !corrupt_lines.is_empty() || filtered_purged {
        rewrite_spool_file_atomic(db_path, &records).map_err(|error| {
            DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "rewrite cleaned operational history pending spool",
                message: error.to_string(),
            }
        })?
    } else {
        raw.len() as u64
    };

    Ok(RecoveredPendingSpool {
        records,
        max_sequence,
        bytes,
    })
}

/// Atomically rewrites `<db_path>-pending` (or removes it when `records` is empty).
pub(crate) fn rewrite_spool_file_atomic(
    db_path: &Path,
    records: &VecDeque<OperationalHistoryWriteRecord>,
) -> io::Result<u64> {
    let spool_path = pending_spool_path(db_path);
    if records.is_empty() {
        match fs::remove_file(&spool_path) {
            Ok(()) => sync_parent_dir(&spool_path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        return Ok(0);
    }
    let tmp_path = pending_spool_tmp_path(db_path);
    let mut payload = Vec::new();
    for record in records {
        payload.extend_from_slice(&encode_spool_line(record));
    }
    let written = payload.len() as u64;
    let mut file = open_private_file(&tmp_path, false, true)?;
    file.write_all(&payload)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp_path, &spool_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&spool_path, fs::Permissions::from_mode(0o600));
    }
    sync_parent_dir(&spool_path);
    Ok(written)
}

/// Writer-thread-exclusive owner of `<db_path>-pending` and its queued records.
pub(crate) struct PendingSpoolWriter {
    db_path: PathBuf,
    file: Option<File>,
    records: VecDeque<OperationalHistoryWriteRecord>,
    bytes: u64,
    overlay: std::sync::Arc<PendingHistoryOverlay>,
}

pub(crate) enum SpoolAppendError {
    CapReached,
    StorageFull { detail: String },
    Io(String),
}

impl PendingSpoolWriter {
    pub(crate) fn new(
        db_path: PathBuf,
        recovered: VecDeque<OperationalHistoryWriteRecord>,
        recovered_bytes: u64,
        overlay: std::sync::Arc<PendingHistoryOverlay>,
    ) -> Self {
        Self {
            db_path,
            file: None,
            records: recovered,
            bytes: recovered_bytes,
            overlay,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    pub(crate) fn peek_chunk(&self, limit: usize) -> Vec<&OperationalHistoryWriteRecord> {
        self.records.iter().take(limit).collect()
    }

    pub(crate) fn append_records(
        &mut self,
        records: Vec<OperationalHistoryWriteRecord>,
    ) -> Result<usize, SpoolAppendError> {
        if records.is_empty() {
            return Ok(0);
        }
        let mut payload = Vec::new();
        for record in &records {
            payload.extend_from_slice(&encode_spool_line(record));
        }
        let add_bytes = payload.len() as u64;
        let cap = self.overlay.cap_bytes();
        if self.bytes.saturating_add(add_bytes) > cap {
            return Err(SpoolAppendError::CapReached);
        }
        let spool_path = pending_spool_path(&self.db_path);
        let created = self.file.is_none();
        if self.file.is_none() {
            let file = open_private_file(&spool_path, true, false).map_err(map_io_spool_error)?;
            self.file = Some(file);
        }
        let write_result = {
            let file = self.file.as_mut().expect("spool file opened");
            file.write_all(&payload).and_then(|()| {
                if created {
                    file.sync_all()
                } else {
                    file.sync_data()
                }
            })
        };
        if let Err(error) = write_result {
            self.file = None;
            return Err(map_io_spool_error(error));
        }
        if created {
            sync_parent_dir(&spool_path);
        }
        self.bytes = self.bytes.saturating_add(add_bytes);
        let overlay_events: Vec<HistoryEvent> =
            records.iter().map(|record| record.event.clone()).collect();
        let count = records.len();
        self.records.extend(records);
        self.overlay.push_events(overlay_events, self.bytes);
        Ok(count)
    }

    /// Called ONLY AFTER the first `count` records have been committed to SQLite.
    /// Updates the in-memory queue and read overlay immediately; call `sync_after_drain`
    /// once the drain pass completes (or stops on busy/error) so multi-chunk drains stay O(N).
    pub(crate) fn pop_committed_chunk(&mut self, count: usize) {
        let mut committed_ids = HashSet::with_capacity(count);
        for _ in 0..count.min(self.records.len()) {
            if let Some(record) = self.records.pop_front() {
                committed_ids.insert(record.event.event_id);
            }
        }
        if self.records.is_empty() {
            self.overlay.clear();
        } else {
            self.overlay
                .remove_committed_ids(&committed_ids, self.bytes);
        }
    }

    /// Rewrites or unlinks `<db_path>-pending` after one or more chunks committed to SQLite.
    pub(crate) fn sync_after_drain(&mut self) -> io::Result<()> {
        self.file = None;
        self.bytes = rewrite_spool_file_atomic(&self.db_path, &self.records)?;
        if self.records.is_empty() {
            self.overlay.clear();
        } else {
            self.overlay
                .remove_committed_ids(&HashSet::new(), self.bytes);
        }
        Ok(())
    }

    /// Drops records belonging to purged Rooms/agents and rewrites `<db_path>-pending`.
    pub(crate) fn compact_purged(
        &mut self,
        mut is_purged: impl FnMut(&HistoryEvent) -> bool,
    ) -> io::Result<usize> {
        if self.records.is_empty() {
            return Ok(0);
        }
        let before = self.records.len();
        let mut dropped_ids = HashSet::new();
        self.records.retain(|record| {
            if is_purged(&record.event) {
                dropped_ids.insert(record.event.event_id.clone());
                false
            } else {
                true
            }
        });
        let removed = before.saturating_sub(self.records.len());
        if removed == 0 {
            return Ok(0);
        }
        self.file = None;
        self.bytes = rewrite_spool_file_atomic(&self.db_path, &self.records)?;
        if self.records.is_empty() {
            self.overlay.clear();
        } else {
            self.overlay.remove_committed_ids(&dropped_ids, self.bytes);
        }
        Ok(removed)
    }
}

fn map_io_spool_error(error: io::Error) -> SpoolAppendError {
    if storage_full::is_io_storage_full(&error) {
        SpoolAppendError::StorageFull {
            detail: error.to_string(),
        }
    } else {
        SpoolAppendError::Io(error.to_string())
    }
}

/// Copies `<source>-pending` alongside `<destination>-pending` (mode `0600`, fsynced)
/// when present, used by database copy/backup helpers (e.g. `copy_before_join`).
pub fn copy_pending_spool_if_present(source_db: &Path, destination_db: &Path) -> io::Result<bool> {
    let source = pending_spool_path(source_db);
    let data = match fs::read(&source) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let dest = pending_spool_path(destination_db);
    let mut file = open_private_file(&dest, false, true)?;
    file.write_all(&data)?;
    file.sync_all()?;
    sync_parent_dir(&dest);
    Ok(true)
}
