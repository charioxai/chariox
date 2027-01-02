// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded, ordered in-memory write queue for `OperationalHistoryStore`.
//!
//! One dedicated writer thread owns `writer_connection` and executes all history
//! appends, transcript upserts, and archive outbox enqueues in strict FIFO order.
//! When `operational.db` is held `SQLITE_BUSY` by another connection or process,
//! the head batch stays at the front of the in-memory queue and is retried until
//! the file is free — never discarded — while callers wait only briefly and then
//! receive `HistoryWriteOutcome::KeptPending`. When the memory cap is reached or
//! SQLite returns a non-busy hard error (disk full, corrupt, I/O error), new
//! writes are refused immediately with one plain sentence so nothing accepted is
//! silently lost.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::DaemonError;

use super::{
    history_event_kind_key, history_event_merge_key, public_history, range_cache,
    searchable_metadata, unix_epoch_ms, HistoryEvent, HistoryEventKind, HistoryEventTurnContext,
    SessionHistoryEntry, OPERATIONAL_HISTORY_ANSWERED_SESSION_SQL, OPERATIONAL_HISTORY_INSERT_SQL,
};

pub const OPERATIONAL_HISTORY_PENDING_RECORD_LIMIT: usize = 4_096;
/// 32 MiB holds roughly 10-15 minutes of active multi-agent output while bounding
/// kernel RSS if an external holder locks `operational.db` indefinitely.
pub const OPERATIONAL_HISTORY_PENDING_BYTES_LIMIT: usize = 32 * 1024 * 1024;
pub(super) const OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT: usize = 256;
pub(super) const OPERATIONAL_HISTORY_WRITER_BUSY_TIMEOUT: Duration = Duration::from_millis(200);
pub(super) const OPERATIONAL_HISTORY_BUSY_PAUSE: Duration = Duration::from_millis(50);
const OPERATIONAL_HISTORY_HARD_ERROR_RETRY_PAUSE: Duration = Duration::from_millis(250);
const OPERATIONAL_HISTORY_CALLER_WAIT: Duration = Duration::from_millis(1_500);
const OPERATIONAL_HISTORY_BACKLOGGED_CALLER_WAIT: Duration = Duration::from_millis(50);
const OPERATIONAL_HISTORY_SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(15);
const OPERATIONAL_HISTORY_PUBLIC_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
const OPERATIONAL_HISTORY_HARD_ERROR_COOLDOWN: Duration = Duration::from_secs(5);

pub const HISTORY_QUEUE_FULL_MESSAGE: &str =
    "The history file is busy and its memory queue is full; your message was not taken. Keep your text and try again shortly.";
pub const HISTORY_HARD_ERROR_MESSAGE: &str =
    "The history file could not be written on this machine; your message was not taken. Keep your text and check disk space before trying again.";

/// Outcome of one operational history write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryWriteOutcome {
    /// Committed to `operational.db`.
    Committed,
    /// Operational history capture is disabled; nothing needed to be stored.
    Skipped,
    /// `operational.db` was busy; the writer thread keeps this write in memory,
    /// in sequence order, and retries until the file is free.
    KeptPending,
}

#[derive(Debug, Clone)]
pub(super) struct OperationalHistoryWriteRecord {
    pub(super) event: HistoryEvent,
    pub(super) event_json: String,
    pub(super) metadata_text: String,
    pub(super) merge_key: Option<String>,
}

impl OperationalHistoryWriteRecord {
    pub(super) fn from_event(event: &HistoryEvent) -> Result<Self, DaemonError> {
        let event_json =
            serde_json::to_string(event).map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: event.session_id.clone(),
                operation: "encode operational history event",
                message: error.to_string(),
            })?;
        let metadata_text = searchable_metadata(event);
        let merge_key = history_event_merge_key(event).map(str::to_string);
        Ok(Self {
            event: event.clone(),
            event_json,
            metadata_text,
            merge_key,
        })
    }

    pub(super) fn memory_bytes(&self) -> usize {
        self.event_json
            .len()
            .saturating_add(self.metadata_text.len())
            .saturating_add(self.merge_key.as_ref().map_or(0, String::len))
            .saturating_add(256)
    }
}

pub(super) type WriteResultSlot<T> = Arc<WriteSlot<Result<T, String>>>;

#[derive(Debug)]
enum SlotState<T> {
    Waiting(Option<thread::Thread>),
    Completed(T),
    TimedOut,
}

#[derive(Debug)]
pub(super) struct WriteSlot<T> {
    state: Mutex<SlotState<T>>,
}

impl<T> WriteSlot<T> {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SlotState::Waiting(None)),
        })
    }

    pub(super) fn complete(&self, result: T) {
        let waiter = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let SlotState::Waiting(waiter) = &mut *guard {
                let waiter = waiter.take();
                *guard = SlotState::Completed(result);
                waiter
            } else {
                None
            }
        };
        if let Some(thread) = waiter {
            thread.unpark();
        }
    }

    /// Atomically completes a still-waiting slot with `result` and wakes its caller.
    /// Returns `false` if the caller already timed out (and accepted the write as `KeptPending`).
    pub(super) fn try_fail_if_waiting(&self, result: T) -> bool {
        let waiter = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let SlotState::Waiting(waiter) = &mut *guard {
                let waiter = waiter.take();
                *guard = SlotState::Completed(result);
                Some(waiter)
            } else {
                None
            }
        };
        match waiter {
            Some(Some(thread)) => {
                thread.unpark();
                true
            }
            Some(None) => true,
            None => false,
        }
    }

    pub(super) fn wait(&self) -> Option<T> {
        loop {
            {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match &mut *guard {
                    SlotState::Waiting(waiter) => {
                        *waiter = Some(thread::current());
                    }
                    SlotState::Completed(_) => {
                        return match std::mem::replace(&mut *guard, SlotState::TimedOut) {
                            SlotState::Completed(value) => Some(value),
                            SlotState::Waiting(_) | SlotState::TimedOut => None,
                        };
                    }
                    SlotState::TimedOut => return None,
                }
            }
            thread::park();
        }
    }

    pub(super) fn wait_timeout(&self, timeout: Duration) -> Option<T> {
        let mut deadline: Option<Instant> = None;
        loop {
            let remaining = {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match &mut *guard {
                    SlotState::Completed(_) => {
                        return match std::mem::replace(&mut *guard, SlotState::TimedOut) {
                            SlotState::Completed(value) => Some(value),
                            SlotState::Waiting(_) | SlotState::TimedOut => None,
                        };
                    }
                    SlotState::TimedOut => return None,
                    SlotState::Waiting(waiter) => {
                        let remaining = match deadline {
                            None => {
                                if timeout.is_zero() {
                                    *guard = SlotState::TimedOut;
                                    return None;
                                }
                                deadline = Some(Instant::now() + timeout);
                                timeout
                            }
                            Some(end) => {
                                let rem = end.saturating_duration_since(Instant::now());
                                if rem.is_zero() {
                                    *guard = SlotState::TimedOut;
                                    return None;
                                }
                                rem
                            }
                        };
                        *waiter = Some(thread::current());
                        remaining
                    }
                }
            };
            thread::park_timeout(remaining);
        }
    }
}

#[derive(Debug)]
pub(super) struct AppendRequest {
    pub(super) records: Vec<OperationalHistoryWriteRecord>,
    pub(super) bytes: usize,
    pub(super) response: Arc<WriteSlot<Result<(), String>>>,
}

#[derive(Debug)]
pub(super) struct UpsertTranscriptRequest {
    pub(super) session_id: String,
    pub(super) agent_id: Option<String>,
    pub(super) merge_key: String,
    pub(super) entry: SessionHistoryEntry,
    pub(super) context: HistoryEventTurnContext,
    pub(super) newest: bool,
    pub(super) append_if_missing: Option<OperationalHistoryWriteRecord>,
    pub(super) bytes: usize,
    pub(super) response: Arc<WriteSlot<Result<Option<HistoryEvent>, String>>>,
}

#[derive(Debug)]
pub(super) struct ArchiveEnqueueRequest {
    pub(super) items: Vec<(String, String, Option<String>)>,
    pub(super) bytes: usize,
    pub(super) response: Arc<WriteSlot<Result<(), String>>>,
}

pub(super) type DirectSqlWork = Arc<dyn Fn(&mut Connection) -> rusqlite::Result<()> + Send + Sync>;

pub(super) struct DirectSqlRequest {
    pub(super) operation: &'static str,
    pub(super) work: DirectSqlWork,
    pub(super) bytes: usize,
    pub(super) response: WriteResultSlot<()>,
}

impl fmt::Debug for DirectSqlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectSqlRequest")
            .field("operation", &self.operation)
            .field("bytes", &self.bytes)
            .finish()
    }
}

#[derive(Debug)]
enum WriterOp {
    Append(AppendRequest),
    UpsertTranscript(Box<UpsertTranscriptRequest>),
    EnqueueArchive(ArchiveEnqueueRequest),
    DirectSql(DirectSqlRequest),
    Flush(Arc<WriteSlot<Result<(), String>>>),
}

impl WriterOp {
    fn record_count(&self) -> usize {
        match self {
            Self::Append(req) => req.records.len(),
            Self::UpsertTranscript(_) => 1,
            Self::EnqueueArchive(req) => req.items.len(),
            Self::DirectSql(_) => 1,
            Self::Flush(_) => 0,
        }
    }

    fn memory_bytes(&self) -> usize {
        match self {
            Self::Append(req) => req.bytes,
            Self::UpsertTranscript(req) => req.bytes,
            Self::EnqueueArchive(req) => req.bytes,
            Self::DirectSql(req) => req.bytes,
            Self::Flush(_) => 0,
        }
    }

    fn try_fail_if_waiting(&self, message: String) -> bool {
        match self {
            Self::Append(req) => req.response.try_fail_if_waiting(Err(message)),
            Self::UpsertTranscript(req) => req.response.try_fail_if_waiting(Err(message)),
            Self::EnqueueArchive(req) => req.response.try_fail_if_waiting(Err(message)),
            Self::DirectSql(req) => req.response.try_fail_if_waiting(Err(message)),
            Self::Flush(slot) => slot.try_fail_if_waiting(Err(message)),
        }
    }

    fn fail(self, message: String) {
        match self {
            Self::Append(req) => req.response.complete(Err(message)),
            Self::UpsertTranscript(req) => req.response.complete(Err(message)),
            Self::EnqueueArchive(req) => req.response.complete(Err(message)),
            Self::DirectSql(req) => req.response.complete(Err(message)),
            Self::Flush(slot) => slot.complete(Err(message)),
        }
    }
}

type UpsertIdentityKey = (String, Option<String>, String);

const POST_COMMIT_HARD_ERROR: u8 = 1 << 0;
const POST_COMMIT_BUSY_BACKLOGGED: u8 = 1 << 1;
const POST_COMMIT_DRAIN_WAITERS: u8 = 1 << 2;
const POST_COMMIT_PENDING_UPSERTS: u8 = 1 << 3;

#[derive(Debug)]
pub(super) struct WriterQueueState {
    queue: VecDeque<WriterOp>,
    pending_upsert_identities: HashMap<UpsertIdentityKey, Vec<(String, u64)>>,
    worker_waiting: bool,
    drain_waiters: usize,
    busy_backlogged: bool,
    busy_warned: bool,
    hard_error: Option<(String, Instant)>,
    hard_error_warned: bool,
    closing: bool,
    shutdown_deadline: Option<Instant>,
    record_limit: usize,
    bytes_limit: usize,
    caller_wait: Duration,
    shutdown_flush_timeout: Duration,
    public_flush_timeout: Duration,
    hard_error_cooldown: Duration,
    injected_hard_error: Option<String>,
    #[cfg(test)]
    commit_stall: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    #[cfg(test)]
    hard_error_resolution_stall:
        Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
}

impl Default for WriterQueueState {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            pending_upsert_identities: HashMap::new(),
            worker_waiting: false,
            drain_waiters: 0,
            busy_backlogged: false,
            busy_warned: false,
            hard_error: None,
            hard_error_warned: false,
            closing: false,
            shutdown_deadline: None,
            record_limit: OPERATIONAL_HISTORY_PENDING_RECORD_LIMIT,
            bytes_limit: OPERATIONAL_HISTORY_PENDING_BYTES_LIMIT,
            caller_wait: OPERATIONAL_HISTORY_CALLER_WAIT,
            shutdown_flush_timeout: OPERATIONAL_HISTORY_SHUTDOWN_FLUSH_TIMEOUT,
            public_flush_timeout: OPERATIONAL_HISTORY_PUBLIC_FLUSH_TIMEOUT,
            hard_error_cooldown: OPERATIONAL_HISTORY_HARD_ERROR_COOLDOWN,
            injected_hard_error: None,
            #[cfg(test)]
            commit_stall: None,
            #[cfg(test)]
            hard_error_resolution_stall: None,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct OperationalHistoryWriterHealth {
    pub(super) committed_batches: AtomicU64,
    pub(super) committed_records: AtomicU64,
    pub(super) max_batch_records: AtomicU64,
    pub(super) hard_error_notices: AtomicU64,
    pub(super) rejected_record_notices: AtomicU64,
    pub(super) closing: AtomicBool,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OperationalHistoryWriterHealthSnapshot {
    pub(super) committed_batches: u64,
    pub(super) committed_records: u64,
    pub(super) max_batch_records: u64,
}

#[derive(Debug)]
pub(super) struct WriterShared {
    pub(super) state: Mutex<WriterQueueState>,
    pub(super) cvar: Condvar,
    pub(super) drained_cvar: Condvar,
    pub(super) health: Arc<OperationalHistoryWriterHealth>,
    pub(super) pending_records: AtomicUsize,
    pub(super) pending_bytes: AtomicUsize,
    pub(super) in_flight: AtomicBool,
    pub(super) post_commit_flags: AtomicU8,
}

impl WriterShared {
    pub(super) fn new(health: Arc<OperationalHistoryWriterHealth>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(WriterQueueState::default()),
            cvar: Condvar::new(),
            drained_cvar: Condvar::new(),
            health,
            pending_records: AtomicUsize::new(0),
            pending_bytes: AtomicUsize::new(0),
            in_flight: AtomicBool::new(false),
            post_commit_flags: AtomicU8::new(0),
        })
    }

    fn sync_post_commit_flags(&self, guard: &WriterQueueState) {
        let mut flags = 0u8;
        if guard.hard_error.is_some() {
            flags |= POST_COMMIT_HARD_ERROR;
        }
        if guard.busy_backlogged {
            flags |= POST_COMMIT_BUSY_BACKLOGGED;
        }
        if guard.drain_waiters > 0 {
            flags |= POST_COMMIT_DRAIN_WAITERS;
        }
        if !guard.pending_upsert_identities.is_empty() {
            flags |= POST_COMMIT_PENDING_UPSERTS;
        }
        self.post_commit_flags.store(flags, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub(super) struct OperationalHistoryWriter {
    pub(super) shared: Arc<WriterShared>,
    pub(super) worker: Mutex<Option<JoinHandle<()>>>,
}

impl OperationalHistoryWriter {
    pub(super) fn spawn(
        writer_connection: Connection,
        projector: Arc<public_history::ProjectorSlot>,
        committed_revision: Arc<AtomicU64>,
        range_cache: Arc<range_cache::RangeCache>,
    ) -> Result<Self, DaemonError> {
        let health = Arc::new(OperationalHistoryWriterHealth::default());
        let shared = WriterShared::new(Arc::clone(&health));
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("chariox-history-writer".to_string())
            // MP-08 / MP-10 / MP-11: joined messages are re-projected here.
            .stack_size(crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(move || {
                run_operational_history_writer(
                    writer_connection,
                    worker_shared,
                    projector,
                    committed_revision,
                    range_cache,
                )
            })
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "start operational history writer",
                message: error.to_string(),
            })?;
        Ok(Self {
            shared,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub(super) fn pending_counts(&self) -> (usize, usize) {
        (
            self.shared.pending_records.load(Ordering::Acquire),
            self.shared.pending_bytes.load(Ordering::Acquire),
        )
    }

    pub(super) fn wake(&self) {
        self.shared.cvar.notify_all();
    }

    /// Pre-checks whether the history writer can accept a new write before
    /// admitting a prompt or steering a provider.
    pub(super) fn ensure_writable_for_admission(&self) -> Result<(), DaemonError> {
        let guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closing {
            return Err(history_writer_error(
                "operational history writer stopped".into(),
            ));
        }
        let pending_records = self.shared.pending_records.load(Ordering::Acquire);
        let pending_bytes = self.shared.pending_bytes.load(Ordering::Acquire);
        if let Some((error, recorded_at)) = &guard.hard_error {
            if pending_records > 0 || recorded_at.elapsed() < guard.hard_error_cooldown {
                return Err(history_writer_error(error.clone()));
            }
        }
        if pending_records >= guard.record_limit || pending_bytes >= guard.bytes_limit {
            return Err(history_writer_error(HISTORY_QUEUE_FULL_MESSAGE.into()));
        }
        Ok(())
    }

    pub(super) fn enqueue_append(
        &self,
        records: Vec<OperationalHistoryWriteRecord>,
    ) -> Result<(WriteResultSlot<()>, Duration), DaemonError> {
        let bytes: usize = records
            .iter()
            .map(OperationalHistoryWriteRecord::memory_bytes)
            .sum();
        let slot = WriteSlot::new();
        let op = WriterOp::Append(AppendRequest {
            records,
            bytes,
            response: Arc::clone(&slot),
        });
        let wait = self.enqueue_op(op)?;
        Ok((slot, wait))
    }

    pub(super) fn pending_upsert_identity(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        merge_key: &str,
        newest: bool,
    ) -> Option<(String, u64)> {
        let guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entries = guard.pending_upsert_identities.get(&(
            session_id.to_string(),
            agent_id.map(str::to_string),
            merge_key.to_string(),
        ))?;
        if newest {
            entries.last().cloned()
        } else {
            entries.first().cloned()
        }
    }

    pub(super) fn enqueue_upsert(
        &self,
        request: UpsertTranscriptRequest,
    ) -> Result<(WriteResultSlot<Option<HistoryEvent>>, Duration), DaemonError> {
        let slot = Arc::clone(&request.response);
        let wait = self.enqueue_op(WriterOp::UpsertTranscript(Box::new(request)))?;
        Ok((slot, wait))
    }

    pub(super) fn enqueue_direct_sql(
        &self,
        operation: &'static str,
        bytes: usize,
        work: DirectSqlWork,
    ) -> Result<(WriteResultSlot<()>, Duration), DaemonError> {
        let slot = WriteSlot::new();
        let op = WriterOp::DirectSql(DirectSqlRequest {
            operation,
            work,
            bytes: bytes.saturating_add(128),
            response: Arc::clone(&slot),
        });
        let wait = self.enqueue_op(op)?;
        Ok((slot, wait))
    }

    pub(super) fn enqueue_archive(
        &self,
        items: Vec<(String, String, Option<String>)>,
    ) -> Result<(WriteResultSlot<()>, Duration), DaemonError> {
        let bytes: usize = items
            .iter()
            .map(|(id, json, _)| id.len().saturating_add(json.len()).saturating_add(64))
            .sum();
        let slot = WriteSlot::new();
        let op = WriterOp::EnqueueArchive(ArchiveEnqueueRequest {
            items,
            bytes,
            response: Arc::clone(&slot),
        });
        let wait = self.enqueue_op(op)?;
        Ok((slot, wait))
    }

    pub(super) fn enqueue_flush(
        &self,
    ) -> Result<(Arc<WriteSlot<Result<(), String>>>, Duration), DaemonError> {
        let slot = WriteSlot::new();
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closing {
            return Err(history_writer_error(
                "operational history writer stopped".into(),
            ));
        }
        let has_pending = self.shared.pending_records.load(Ordering::Acquire) > 0
            || self.shared.in_flight.load(Ordering::SeqCst);
        if has_pending {
            if let Some((error, _)) = &guard.hard_error {
                return Err(history_writer_error(error.clone()));
            }
        }
        let timeout = guard.public_flush_timeout;
        guard.queue.push_back(WriterOp::Flush(Arc::clone(&slot)));
        let should_wake = guard.worker_waiting;
        drop(guard);
        if should_wake {
            self.shared.cvar.notify_one();
        }
        Ok((slot, timeout))
    }

    fn enqueue_op(&self, op: WriterOp) -> Result<Duration, DaemonError> {
        let op_records = op.record_count();
        let op_bytes = op.memory_bytes();
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closing {
            return Err(history_writer_error(
                "operational history writer stopped".into(),
            ));
        }
        if op_records > 0 {
            let pending_records = self.shared.pending_records.load(Ordering::Acquire);
            let pending_bytes = self.shared.pending_bytes.load(Ordering::Acquire);
            if pending_records.saturating_add(op_records) > guard.record_limit
                || pending_bytes.saturating_add(op_bytes) > guard.bytes_limit
            {
                return Err(history_writer_error(HISTORY_QUEUE_FULL_MESSAGE.into()));
            }
            if let Some((error, _)) = &guard.hard_error {
                if pending_records > 0 {
                    return Err(history_writer_error(error.clone()));
                }
            }
        }
        let wait = if guard.busy_backlogged {
            OPERATIONAL_HISTORY_BACKLOGGED_CALLER_WAIT.min(guard.caller_wait)
        } else {
            guard.caller_wait
        };
        if op_records > 0 {
            self.shared
                .pending_records
                .fetch_add(op_records, Ordering::AcqRel);
            self.shared
                .pending_bytes
                .fetch_add(op_bytes, Ordering::AcqRel);
        }
        if record_op_merge_keys(&mut guard.pending_upsert_identities, &op) {
            self.shared.sync_post_commit_flags(&guard);
        }
        guard.queue.push_back(op);
        let should_wake = guard.worker_waiting;
        drop(guard);
        if should_wake {
            self.shared.cvar.notify_one();
        }
        Ok(wait)
    }

    /// Waits up to `timeout` for all currently queued in-memory writes to commit
    /// to `operational.db`. Used on normal stop, hot reload, and deterministic tests.
    pub(super) fn flush_pending_with_timeout(&self, timeout: Duration) -> Result<(), DaemonError> {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.drain_waiters = guard.drain_waiters.saturating_add(1);
        self.shared.sync_post_commit_flags(&guard);
        self.shared.cvar.notify_all();
        let mut timed_out_counts: Option<(usize, usize)> = None;
        while (!guard.queue.is_empty() || self.shared.in_flight.load(Ordering::SeqCst))
            && !guard.closing
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                timed_out_counts = Some((
                    self.shared.pending_records.load(Ordering::Acquire),
                    self.shared.pending_bytes.load(Ordering::Acquire),
                ));
                break;
            }
            let (next, _) = self
                .shared
                .drained_cvar
                .wait_timeout(guard, remaining.min(Duration::from_millis(100)))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        guard.drain_waiters = guard.drain_waiters.saturating_sub(1);
        self.shared.sync_post_commit_flags(&guard);
        let hard_err = guard.hard_error.as_ref().map(|(error, _)| error.clone());
        drop(guard);
        if let Some((pending, bytes)) = timed_out_counts {
            crate::logging::error_with_fields(
                "daemon.history_writer",
                "operational history writes could not finish before shutdown",
                serde_json::json!({
                    "pending_records": pending,
                    "pending_bytes": bytes,
                    "timeout_ms": timeout.as_millis() as u64,
                }),
            );
            return Err(DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "flush operational history on shutdown",
                message: format!(
                    "Operational history still had {pending} unwritten record(s) when shutdown timed out while the history file remained busy."
                ),
            });
        }
        if let Some(error) = hard_err {
            return Err(history_writer_error(error));
        }
        Ok(())
    }

    pub(super) fn flush_for_shutdown(&self) -> Result<(), DaemonError> {
        let timeout = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shutdown_flush_timeout;
        self.flush_pending_with_timeout(timeout)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_limits_for_test(&self, record_limit: usize, bytes_limit: usize) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.record_limit = record_limit;
        guard.bytes_limit = bytes_limit;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_caller_wait_for_test(&self, wait: Duration) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.caller_wait = wait;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_shutdown_flush_timeout_for_test(&self, timeout: Duration) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.shutdown_flush_timeout = timeout;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_injected_hard_error_for_test(&self, message: Option<String>) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.injected_hard_error = message;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_hard_error_cooldown_for_test(&self, cooldown: Duration) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.hard_error_cooldown = cooldown;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn hard_error_notice_count_for_test(&self) -> u64 {
        self.shared
            .health
            .hard_error_notices
            .load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn rejected_record_notice_count_for_test(&self) -> u64 {
        self.shared
            .health
            .rejected_record_notices
            .load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn stall_next_commit_for_test(
        &self,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.commit_stall = Some((entered, release));
    }

    #[cfg(test)]
    pub(super) fn stall_next_hard_error_resolution(
        &self,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        let mut guard = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.hard_error_resolution_stall = Some((entered, release));
    }
}

impl Drop for OperationalHistoryWriter {
    fn drop(&mut self) {
        self.shared.health.closing.store(true, Ordering::Release);
        {
            let mut guard = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.closing = true;
            // Dropping without `flush_for_shutdown` stops after the in-flight attempt
            // so teardown never hangs indefinitely on an external lock.
            guard.shutdown_deadline.get_or_insert_with(Instant::now);
        }
        self.shared.cvar.notify_all();
        self.shared.drained_cvar.notify_all();
        if let Some(worker) = self
            .worker
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = worker.join();
        }
        let committed_records = self.shared.health.committed_records.load(Ordering::Acquire);
        if committed_records > 0 {
            crate::logging::info_with_fields(
                "daemon.history_writer",
                "operational history writer stopped",
                serde_json::json!({
                    "committed_batches": self.shared.health.committed_batches.load(Ordering::Acquire),
                    "committed_records": committed_records,
                    "max_batch_records": self.shared.health.max_batch_records.load(Ordering::Acquire),
                }),
            );
        }
    }
}

pub(super) fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

fn is_sqlite_storage_hard_error(error: &rusqlite::Error) -> bool {
    crate::durable_state::storage_full::is_storage_full(error)
        || matches!(
            error.sqlite_error_code(),
            Some(
                rusqlite::ErrorCode::SystemIoFailure
                    | rusqlite::ErrorCode::ReadOnly
                    | rusqlite::ErrorCode::CannotOpen
                    | rusqlite::ErrorCode::DatabaseCorrupt
                    | rusqlite::ErrorCode::NotADatabase
                    | rusqlite::ErrorCode::OutOfMemory
                    | rusqlite::ErrorCode::PermissionDenied
                    | rusqlite::ErrorCode::FileLockingProtocolFailed
                    | rusqlite::ErrorCode::AuthorizationForStatementDenied
                    | rusqlite::ErrorCode::NoLargeFileSupport
            )
        )
}

fn push_unique_identity(
    map: &mut HashMap<UpsertIdentityKey, Vec<(String, u64)>>,
    key: UpsertIdentityKey,
    identity: (String, u64),
) {
    let entries = map.entry(key).or_default();
    if !entries.iter().any(|(id, _)| id == &identity.0) {
        entries.push(identity);
    }
}

fn record_op_merge_keys(
    map: &mut HashMap<UpsertIdentityKey, Vec<(String, u64)>>,
    op: &WriterOp,
) -> bool {
    let mut added = false;
    match op {
        WriterOp::Append(req) => {
            for record in &req.records {
                if let (Some(session_id), Some(merge_key)) =
                    (record.event.session_id.as_ref(), record.merge_key.as_ref())
                {
                    push_unique_identity(
                        map,
                        (
                            session_id.clone(),
                            record.event.agent_id.clone(),
                            merge_key.clone(),
                        ),
                        (record.event.event_id.clone(), record.event.sequence),
                    );
                    added = true;
                }
            }
        }
        WriterOp::UpsertTranscript(req) => {
            if let Some(record) = req.append_if_missing.as_ref() {
                push_unique_identity(
                    map,
                    (
                        req.session_id.clone(),
                        req.agent_id.clone(),
                        req.merge_key.clone(),
                    ),
                    (record.event.event_id.clone(), record.event.sequence),
                );
                added = true;
            }
        }
        WriterOp::EnqueueArchive(_) | WriterOp::DirectSql(_) | WriterOp::Flush(_) => {}
    }
    added
}

fn rebuild_pending_merge_keys(guard: &mut WriterQueueState) {
    guard.pending_upsert_identities.clear();
    for op in &guard.queue {
        let _ = record_op_merge_keys(&mut guard.pending_upsert_identities, op);
    }
}

pub(super) fn history_writer_error(message: String) -> DaemonError {
    DaemonError::SessionHistoryFailed {
        session_id: None,
        operation: "write operational history",
        message,
    }
}

pub(super) fn block_on_wait<T>(f: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

pub(super) fn log_kept_pending(
    session_id: Option<&str>,
    agent_id: Option<&str>,
    kind: &str,
    record_count: usize,
    pending_records: usize,
    pending_bytes: usize,
) {
    crate::logging::warn_with_fields(
        "daemon.history_writer",
        "history write kept in memory while history file is busy",
        serde_json::json!({
            "session_id": session_id,
            "agent_id": agent_id,
            "kind": kind,
            "record_count": record_count,
            "pending_records": pending_records,
            "pending_bytes": pending_bytes,
        }),
    );
}

fn run_operational_history_writer(
    mut connection: Connection,
    shared: Arc<WriterShared>,
    projector: Arc<public_history::ProjectorSlot>,
    committed_revision: Arc<AtomicU64>,
    range_cache: Arc<range_cache::RangeCache>,
) {
    let mut reusable_ops: Vec<AppendRequest> = Vec::with_capacity(32);
    loop {
        let moved_work = {
            let mut guard = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while guard.queue.is_empty() && !guard.closing {
                guard.worker_waiting = true;
                guard = shared
                    .cvar
                    .wait(guard)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.worker_waiting = false;
            }
            if guard.queue.is_empty() && guard.closing {
                return;
            }
            match guard.queue.front() {
                Some(WriterOp::Flush(_)) => {
                    if let Some(WriterOp::Flush(slot)) = guard.queue.pop_front() {
                        let notify_drained = if guard.queue.is_empty() {
                            guard.busy_backlogged = false;
                            guard.busy_warned = false;
                            shared.sync_post_commit_flags(&guard);
                            guard.drain_waiters > 0
                        } else {
                            false
                        };
                        drop(guard);
                        if notify_drained {
                            shared.drained_cvar.notify_all();
                        }
                        slot.complete(Ok(()));
                    }
                    continue;
                }
                Some(WriterOp::Append(_)) => {
                    // Move contiguous Append ops out of the queue without cloning while
                    // keeping them accounted for in `pending_records`/`pending_bytes` and
                    // `in_flight` until commit settles.
                    let mut ops = std::mem::take(&mut reusable_ops);
                    ops.clear();
                    let mut record_count = 0usize;
                    let mut total_bytes = 0usize;
                    while let Some(WriterOp::Append(front)) = guard.queue.front() {
                        let next_records = front.records.len();
                        if !ops.is_empty()
                            && record_count.saturating_add(next_records)
                                > OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT
                        {
                            break;
                        }
                        if let Some(WriterOp::Append(req)) = guard.queue.pop_front() {
                            record_count = record_count.saturating_add(req.records.len());
                            total_bytes = total_bytes.saturating_add(req.bytes);
                            ops.push(req);
                            if record_count >= OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT {
                                break;
                            }
                        }
                    }
                    shared.in_flight.store(true, Ordering::SeqCst);
                    let injected = guard.injected_hard_error.clone();
                    #[cfg(test)]
                    let stall = guard.commit_stall.take();
                    MovedWork::Append {
                        ops,
                        record_count,
                        total_bytes,
                        injected,
                        #[cfg(test)]
                        stall,
                    }
                }
                Some(WriterOp::UpsertTranscript(_)) => {
                    let Some(WriterOp::UpsertTranscript(op)) = guard.queue.pop_front() else {
                        continue;
                    };
                    shared.in_flight.store(true, Ordering::SeqCst);
                    let injected = guard.injected_hard_error.clone();
                    MovedWork::Upsert { op, injected }
                }
                Some(WriterOp::EnqueueArchive(_)) => {
                    let Some(WriterOp::EnqueueArchive(op)) = guard.queue.pop_front() else {
                        continue;
                    };
                    shared.in_flight.store(true, Ordering::SeqCst);
                    let injected = guard.injected_hard_error.clone();
                    MovedWork::Archive { op, injected }
                }
                Some(WriterOp::DirectSql(_)) => {
                    let Some(WriterOp::DirectSql(op)) = guard.queue.pop_front() else {
                        continue;
                    };
                    shared.in_flight.store(true, Ordering::SeqCst);
                    let injected = guard.injected_hard_error.clone();
                    MovedWork::DirectSql { op, injected }
                }
                None => continue,
            }
        };

        let attempt_result = match &moved_work {
            MovedWork::Append {
                ops,
                record_count,
                injected,
                #[cfg(test)]
                stall,
                ..
            } => {
                #[cfg(test)]
                if let Some((entered, release)) = stall {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
                if let Some(msg) = injected {
                    Err(AttemptError::StorageHard(msg.clone()))
                } else {
                    commit_append_batch(&mut connection, ops, *record_count, &projector)
                        .map(|()| AttemptOutcome::Appended {
                            record_count: *record_count as u64,
                        })
                        .map_err(AttemptError::from_sqlite)
                }
            }
            MovedWork::Upsert { op, injected } => {
                if let Some(msg) = injected {
                    Err(AttemptError::StorageHard(msg.clone()))
                } else {
                    commit_upsert_transcript(
                        &mut connection,
                        &op.session_id,
                        op.agent_id.as_deref(),
                        &op.merge_key,
                        &op.entry,
                        &op.context,
                        op.newest,
                        op.append_if_missing.as_ref(),
                        &projector,
                    )
                    .map(|event| AttemptOutcome::Upserted(event.map(Box::new)))
                    .map_err(AttemptError::from_sqlite)
                }
            }
            MovedWork::Archive { op, injected } => {
                if let Some(msg) = injected {
                    Err(AttemptError::StorageHard(msg.clone()))
                } else {
                    commit_archive_items(&mut connection, &op.items)
                        .map(|()| AttemptOutcome::Archived)
                        .map_err(AttemptError::from_sqlite)
                }
            }
            MovedWork::DirectSql { op, injected } => {
                if let Some(msg) = injected {
                    Err(AttemptError::StorageHard(msg.clone()))
                } else {
                    (op.work)(&mut connection)
                        .map(|()| AttemptOutcome::DirectSqlCommitted)
                        .map_err(AttemptError::from_sqlite)
                }
            }
        };

        match attempt_result {
            Ok(outcome) => {
                let (committed_records, committed_bytes) = moved_work.accounted_counts();
                shared
                    .pending_records
                    .fetch_sub(committed_records, Ordering::AcqRel);
                shared
                    .pending_bytes
                    .fetch_sub(committed_bytes, Ordering::AcqRel);
                shared.in_flight.store(false, Ordering::SeqCst);
                if shared.post_commit_flags.load(Ordering::SeqCst) != 0 {
                    let notify_drained = {
                        let mut guard = shared
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if guard.hard_error.is_some() {
                            guard.hard_error = None;
                            guard.hard_error_warned = false;
                        }
                        let drained = if guard.queue.is_empty() {
                            guard.busy_backlogged = false;
                            guard.busy_warned = false;
                            if !guard.pending_upsert_identities.is_empty() {
                                guard.pending_upsert_identities.clear();
                            }
                            guard.drain_waiters > 0
                        } else {
                            false
                        };
                        shared.sync_post_commit_flags(&guard);
                        drained
                    };
                    if notify_drained {
                        shared.drained_cvar.notify_all();
                    }
                }
                match (outcome, moved_work) {
                    (
                        AttemptOutcome::Appended { record_count },
                        MovedWork::Append { mut ops, .. },
                    ) => {
                        shared
                            .health
                            .committed_batches
                            .fetch_add(1, Ordering::AcqRel);
                        shared
                            .health
                            .committed_records
                            .fetch_add(record_count, Ordering::AcqRel);
                        shared
                            .health
                            .max_batch_records
                            .fetch_max(record_count, Ordering::AcqRel);
                        if record_count > 0 {
                            committed_revision.fetch_add(1, Ordering::AcqRel);
                        }
                        for req in ops.drain(..) {
                            req.response.complete(Ok(()));
                        }
                        reusable_ops = ops;
                    }
                    (AttemptOutcome::Upserted(event), MovedWork::Upsert { op, .. }) => {
                        let event = event.map(|boxed| *boxed);
                        if event.is_some() {
                            range_cache.invalidate();
                            committed_revision.fetch_add(1, Ordering::AcqRel);
                        }
                        op.response.complete(Ok(event));
                    }
                    (AttemptOutcome::Archived, MovedWork::Archive { op, .. }) => {
                        op.response.complete(Ok(()));
                    }
                    (AttemptOutcome::DirectSqlCommitted, MovedWork::DirectSql { op, .. }) => {
                        op.response.complete(Ok(()));
                    }
                    _ => {}
                }
            }
            Err(AttemptError::Busy(detail)) => {
                // NEVER drop a batch because the file is busy: move it back to the front of
                // the queue in exact order and retry after a short pause unless shutdown timed out.
                let returned_ops = moved_work.into_ops();
                let (warn_counts, shutdown_drain) = {
                    let mut guard = shared
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    shared.in_flight.store(false, Ordering::SeqCst);
                    for op in returned_ops.into_iter().rev() {
                        guard.queue.push_front(op);
                    }
                    guard.busy_backlogged = true;
                    let pending_records = shared.pending_records.load(Ordering::Acquire);
                    let pending_bytes = shared.pending_bytes.load(Ordering::Acquire);
                    let warn_counts = if !std::mem::replace(&mut guard.busy_warned, true) {
                        Some((pending_records, pending_bytes))
                    } else {
                        None
                    };
                    if guard.closing
                        && guard
                            .shutdown_deadline
                            .is_none_or(|deadline| Instant::now() >= deadline)
                    {
                        let unwritten = pending_records;
                        let drain: Vec<WriterOp> = guard.queue.drain(..).collect();
                        shared.pending_records.store(0, Ordering::Release);
                        shared.pending_bytes.store(0, Ordering::Release);
                        guard.busy_backlogged = false;
                        guard.pending_upsert_identities.clear();
                        shared.sync_post_commit_flags(&guard);
                        let notify_drained = guard.drain_waiters > 0;
                        (warn_counts, Some((unwritten, drain, notify_drained)))
                    } else {
                        shared.sync_post_commit_flags(&guard);
                        (warn_counts, None)
                    }
                };
                if let Some((pending_records, pending_bytes)) = warn_counts {
                    crate::logging::warn_with_fields(
                        "daemon.history_writer",
                        "the history file is busy; writes are kept in memory in order until the file is free",
                        serde_json::json!({
                            "error": detail,
                            "pending_records": pending_records,
                            "pending_bytes": pending_bytes,
                        }),
                    );
                }
                if let Some((unwritten, drain, notify_drained)) = shutdown_drain {
                    if notify_drained {
                        shared.drained_cvar.notify_all();
                    }
                    let message = format!(
                        "operational history writer stopped while history file remained busy ({unwritten} records unwritten)"
                    );
                    if unwritten > 0 {
                        crate::logging::error_with_fields(
                            "daemon.history_writer",
                            "operational history writer closed with unwritten records",
                            serde_json::json!({
                                "unwritten_records": unwritten,
                                "error": detail,
                            }),
                        );
                    }
                    for op in drain {
                        op.fail(message.clone());
                    }
                    return;
                }
                let guard = shared
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !guard.closing {
                    let _ = shared
                        .cvar
                        .wait_timeout(guard, OPERATIONAL_HISTORY_BUSY_PAUSE);
                }
            }
            Err(AttemptError::StorageHard(detail)) => {
                #[cfg(test)]
                {
                    let stall = {
                        let mut guard = shared
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.hard_error_resolution_stall.take()
                    };
                    if let Some((entered, release)) = stall {
                        let _ = entered.send(());
                        let _ = release.recv();
                    }
                }
                let message = format!("{HISTORY_HARD_ERROR_MESSAGE} ({detail})");
                let returned_ops = moved_work.into_ops();
                let mut failed_count = 0usize;
                let mut retained_accepted = 0usize;
                let (should_warn, notify_drained, shutdown_unwritten, shutdown_drain) = {
                    let mut guard = shared
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    shared.in_flight.store(false, Ordering::SeqCst);
                    let first_warning = !std::mem::replace(&mut guard.hard_error_warned, true);
                    if first_warning {
                        shared
                            .health
                            .hard_error_notices
                            .fetch_add(1, Ordering::AcqRel);
                    }
                    // Resolve timeout acceptance vs. hard-error rejection atomically
                    // under each response slot's mutex. If the caller is still waiting,
                    // fail it right now so it cannot return `KeptPending`; if timeout
                    // already won, retain the op at the front of the queue in order.
                    let mut kept = Vec::new();
                    let mut failed_records = 0usize;
                    let mut failed_bytes = 0usize;
                    for op in returned_ops {
                        if op.try_fail_if_waiting(message.clone()) {
                            failed_records = failed_records.saturating_add(op.record_count());
                            failed_bytes = failed_bytes.saturating_add(op.memory_bytes());
                            failed_count = failed_count.saturating_add(1);
                        } else {
                            retained_accepted = retained_accepted.saturating_add(op.record_count());
                            kept.push(op);
                        }
                    }
                    if failed_records > 0 {
                        shared
                            .pending_records
                            .fetch_sub(failed_records, Ordering::AcqRel);
                        shared
                            .pending_bytes
                            .fetch_sub(failed_bytes, Ordering::AcqRel);
                    }
                    for op in kept.into_iter().rev() {
                        guard.queue.push_front(op);
                    }
                    guard.hard_error = Some((message.clone(), Instant::now()));
                    let result = if guard.queue.is_empty() {
                        guard.busy_backlogged = false;
                        if !guard.pending_upsert_identities.is_empty() {
                            guard.pending_upsert_identities.clear();
                        }
                        (first_warning, guard.drain_waiters > 0, 0usize, Vec::new())
                    } else if guard.closing
                        && guard
                            .shutdown_deadline
                            .is_none_or(|deadline| Instant::now() >= deadline)
                    {
                        let unwritten = shared.pending_records.load(Ordering::Acquire);
                        let drain: Vec<WriterOp> = guard.queue.drain(..).collect();
                        shared.pending_records.store(0, Ordering::Release);
                        shared.pending_bytes.store(0, Ordering::Release);
                        guard.busy_backlogged = false;
                        guard.pending_upsert_identities.clear();
                        (first_warning, guard.drain_waiters > 0, unwritten, drain)
                    } else {
                        if failed_count > 0 && !guard.pending_upsert_identities.is_empty() {
                            rebuild_pending_merge_keys(&mut guard);
                        }
                        (first_warning, false, 0usize, Vec::new())
                    };
                    shared.sync_post_commit_flags(&guard);
                    result
                };
                if notify_drained {
                    shared.drained_cvar.notify_all();
                }
                if should_warn {
                    crate::logging::error_with_fields(
                        "daemon.history_writer",
                        "operational history write failed with non-busy error",
                        serde_json::json!({
                            "error": detail,
                            "failed_ops": failed_count,
                            "retained_pending_records": retained_accepted,
                        }),
                    );
                }
                if !shutdown_drain.is_empty() {
                    let close_msg = format!(
                        "operational history writer stopped after hard write error ({shutdown_unwritten} records unwritten): {detail}"
                    );
                    for op in shutdown_drain {
                        op.fail(close_msg.clone());
                    }
                    return;
                }
                if retained_accepted > 0 {
                    let guard = shared
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !guard.closing {
                        let _ = shared
                            .cvar
                            .wait_timeout(guard, OPERATIONAL_HISTORY_HARD_ERROR_RETRY_PAUSE);
                    }
                }
            }
            Err(AttemptError::RecordRejected(detail)) => {
                // One unwritable record (damaged existing row, constraint, conversion
                // error) must not poison `guard.hard_error` or wedge healthy subsequent
                // writes. For a multi-op append batch, isolate per request so only the
                // failing request is dropped.
                match moved_work {
                    MovedWork::Append { mut ops, .. } if ops.len() > 1 => {
                        let mut requeue: Vec<WriterOp> = Vec::new();
                        let mut dropped_any = false;
                        {
                            let mut drain_iter = ops.drain(..);
                            while let Some(req) = drain_iter.next() {
                                let req_records = req.records.len();
                                let req_bytes = req.bytes;
                                match commit_append_batch(
                                    &mut connection,
                                    std::slice::from_ref(&req),
                                    req_records,
                                    &projector,
                                )
                                .map_err(AttemptError::from_sqlite)
                                {
                                    Ok(()) => {
                                        shared
                                            .pending_records
                                            .fetch_sub(req_records, Ordering::AcqRel);
                                        shared.pending_bytes.fetch_sub(req_bytes, Ordering::AcqRel);
                                        shared
                                            .health
                                            .committed_batches
                                            .fetch_add(1, Ordering::AcqRel);
                                        shared
                                            .health
                                            .committed_records
                                            .fetch_add(req_records as u64, Ordering::AcqRel);
                                        shared
                                            .health
                                            .max_batch_records
                                            .fetch_max(req_records as u64, Ordering::AcqRel);
                                        if req_records > 0 {
                                            committed_revision.fetch_add(1, Ordering::AcqRel);
                                        }
                                        req.response.complete(Ok(()));
                                    }
                                    Err(AttemptError::RecordRejected(item_detail)) => {
                                        dropped_any = true;
                                        shared
                                            .pending_records
                                            .fetch_sub(req_records, Ordering::AcqRel);
                                        shared.pending_bytes.fetch_sub(req_bytes, Ordering::AcqRel);
                                        shared
                                            .health
                                            .rejected_record_notices
                                            .fetch_add(1, Ordering::AcqRel);
                                        crate::logging::error_with_fields(
                                            "daemon.history_writer",
                                            "dropping unwritable operational history record so subsequent writes continue",
                                            serde_json::json!({
                                                "error": item_detail,
                                                "dropped_records": req_records,
                                            }),
                                        );
                                        req.response.complete(Err(item_detail));
                                    }
                                    Err(AttemptError::Busy(_) | AttemptError::StorageHard(_)) => {
                                        requeue.push(WriterOp::Append(req));
                                        requeue.extend(drain_iter.by_ref().map(WriterOp::Append));
                                        break;
                                    }
                                }
                            }
                        }
                        reusable_ops = ops;
                        let notify_drained = {
                            let mut guard = shared
                                .state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            shared.in_flight.store(false, Ordering::SeqCst);
                            for op in requeue.into_iter().rev() {
                                guard.queue.push_front(op);
                            }
                            if dropped_any && !guard.pending_upsert_identities.is_empty() {
                                rebuild_pending_merge_keys(&mut guard);
                            }
                            let drained = if guard.queue.is_empty() {
                                guard.busy_backlogged = false;
                                guard.busy_warned = false;
                                guard.pending_upsert_identities.clear();
                                guard.drain_waiters > 0
                            } else {
                                false
                            };
                            shared.sync_post_commit_flags(&guard);
                            drained
                        };
                        if notify_drained {
                            shared.drained_cvar.notify_all();
                        }
                    }
                    other => {
                        let (dropped_records, dropped_bytes) = other.accounted_counts();
                        shared
                            .pending_records
                            .fetch_sub(dropped_records, Ordering::AcqRel);
                        shared
                            .pending_bytes
                            .fetch_sub(dropped_bytes, Ordering::AcqRel);
                        let notify_drained = {
                            let mut guard = shared
                                .state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            shared.in_flight.store(false, Ordering::SeqCst);
                            if !guard.pending_upsert_identities.is_empty() {
                                rebuild_pending_merge_keys(&mut guard);
                            }
                            let drained = if guard.queue.is_empty() {
                                guard.busy_backlogged = false;
                                guard.busy_warned = false;
                                guard.pending_upsert_identities.clear();
                                guard.drain_waiters > 0
                            } else {
                                false
                            };
                            shared.sync_post_commit_flags(&guard);
                            drained
                        };
                        if notify_drained {
                            shared.drained_cvar.notify_all();
                        }
                        shared
                            .health
                            .rejected_record_notices
                            .fetch_add(1, Ordering::AcqRel);
                        crate::logging::error_with_fields(
                            "daemon.history_writer",
                            "dropping unwritable operational history record so subsequent writes continue",
                            serde_json::json!({
                                "error": detail,
                                "dropped_records": dropped_records,
                            }),
                        );
                        for op in other.into_ops() {
                            op.fail(detail.clone());
                        }
                    }
                }
            }
        }
    }
}

enum MovedWork {
    Append {
        ops: Vec<AppendRequest>,
        record_count: usize,
        total_bytes: usize,
        injected: Option<String>,
        #[cfg(test)]
        stall: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    },
    Upsert {
        op: Box<UpsertTranscriptRequest>,
        injected: Option<String>,
    },
    Archive {
        op: ArchiveEnqueueRequest,
        injected: Option<String>,
    },
    DirectSql {
        op: DirectSqlRequest,
        injected: Option<String>,
    },
}

impl MovedWork {
    fn accounted_counts(&self) -> (usize, usize) {
        match self {
            Self::Append {
                record_count,
                total_bytes,
                ..
            } => (*record_count, *total_bytes),
            Self::Upsert { op, .. } => (1, op.bytes),
            Self::Archive { op, .. } => (op.items.len(), op.bytes),
            Self::DirectSql { op, .. } => (1, op.bytes),
        }
    }

    fn into_ops(self) -> Vec<WriterOp> {
        match self {
            Self::Append { ops, .. } => ops.into_iter().map(WriterOp::Append).collect(),
            Self::Upsert { op, .. } => vec![WriterOp::UpsertTranscript(op)],
            Self::Archive { op, .. } => vec![WriterOp::EnqueueArchive(op)],
            Self::DirectSql { op, .. } => vec![WriterOp::DirectSql(op)],
        }
    }
}

enum AttemptOutcome {
    Appended { record_count: u64 },
    Upserted(Option<Box<HistoryEvent>>),
    Archived,
    DirectSqlCommitted,
}

enum AttemptError {
    Busy(String),
    StorageHard(String),
    RecordRejected(String),
}

impl AttemptError {
    fn from_sqlite(error: rusqlite::Error) -> Self {
        if is_sqlite_busy(&error) {
            Self::Busy(error.to_string())
        } else if is_sqlite_storage_hard_error(&error) {
            Self::StorageHard(error.to_string())
        } else {
            Self::RecordRejected(error.to_string())
        }
    }
}

fn commit_append_batch(
    connection: &mut Connection,
    ops: &[AppendRequest],
    record_count: usize,
    projector: &public_history::ProjectorSlot,
) -> rusqlite::Result<()> {
    if record_count == 0 {
        return Ok(());
    }
    // Take the write lock first so preparing FTS triggers never upgrades a read
    // transaction into a write transaction (which fails immediately under contention).
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut statement = transaction.prepare_cached(OPERATIONAL_HISTORY_INSERT_SQL)?;
    let mut public_events = Vec::with_capacity(record_count);
    let mut answered: Option<rusqlite::CachedStatement<'_>> = None;
    for record in ops.iter().flat_map(|req| req.records.iter()) {
        let event = &record.event;
        if let (
            HistoryEventKind::ProviderOutput,
            Some(session_id),
            Some(agent_id),
            Some(provider_session_id),
        ) = (
            event.kind,
            event.session_id.as_deref(),
            event.agent_id.as_deref(),
            event.provider_session_id.as_deref(),
        ) {
            let stmt = match answered.as_mut() {
                Some(stmt) => stmt,
                None => answered
                    .insert(transaction.prepare_cached(OPERATIONAL_HISTORY_ANSWERED_SESSION_SQL)?),
            };
            stmt.execute(params![session_id, agent_id, provider_session_id])?;
        }
        let inserted = statement.execute(params![
            event.event_id.as_str(),
            event.sequence as i64,
            event.timestamp_ms as i64,
            history_event_kind_key(event.kind),
            event.session_id.as_deref(),
            event.agent_id.as_deref(),
            event.provider.as_deref(),
            event.model.as_deref(),
            event.turn_id.as_deref(),
            event.prompt_id.as_deref(),
            event.provider_run_id.as_deref(),
            event.workflow_id.as_deref(),
            event.workflow_run_id.as_deref(),
            event.workflow_node_id.as_deref(),
            event.machine_id.as_deref(),
            event.repo_root.as_deref(),
            event.worktree_path.as_deref(),
            event.content.as_deref(),
            event.content_ref.as_deref(),
            record.metadata_text.as_str(),
            record.merge_key.as_deref(),
            record.event_json.as_str(),
        ])?;
        if inserted > 0 {
            public_events.push(event);
        }
    }
    drop(statement);
    drop(answered);
    public_history::write_public_batch(&transaction, &public_events, projector)?;
    transaction.commit()
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keeps the upsert context fields explicit inside the writer thread"
)]
fn commit_upsert_transcript(
    connection: &mut Connection,
    session_id: &str,
    agent_id: Option<&str>,
    merge_key: &str,
    entry: &SessionHistoryEntry,
    context: &HistoryEventTurnContext,
    newest: bool,
    append_if_missing: Option<&OperationalHistoryWriteRecord>,
    projector: &public_history::ProjectorSlot,
) -> rusqlite::Result<Option<HistoryEvent>> {
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let existing_json: Option<String> = transaction
        .query_row(
            if newest {
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id IS ?2 AND merge_key = ?3
                 ORDER BY sequence DESC
                 LIMIT 1"
            } else {
                "SELECT event_json
                 FROM history_events
                 WHERE session_id = ?1 AND agent_id IS ?2 AND merge_key = ?3
                 ORDER BY sequence ASC
                 LIMIT 1"
            },
            params![session_id, agent_id, merge_key],
            |row| row.get(0),
        )
        .optional()?;
    let Some(existing_json) = existing_json else {
        if let Some(record) = append_if_missing {
            let event = &record.event;
            if let (
                HistoryEventKind::ProviderOutput,
                Some(session_id),
                Some(agent_id),
                Some(provider_session_id),
            ) = (
                event.kind,
                event.session_id.as_deref(),
                event.agent_id.as_deref(),
                event.provider_session_id.as_deref(),
            ) {
                transaction.execute(
                    OPERATIONAL_HISTORY_ANSWERED_SESSION_SQL,
                    params![session_id, agent_id, provider_session_id],
                )?;
            }
            let inserted = transaction.execute(
                OPERATIONAL_HISTORY_INSERT_SQL,
                params![
                    event.event_id.as_str(),
                    event.sequence as i64,
                    event.timestamp_ms as i64,
                    history_event_kind_key(event.kind),
                    event.session_id.as_deref(),
                    event.agent_id.as_deref(),
                    event.provider.as_deref(),
                    event.model.as_deref(),
                    event.turn_id.as_deref(),
                    event.prompt_id.as_deref(),
                    event.provider_run_id.as_deref(),
                    event.workflow_id.as_deref(),
                    event.workflow_run_id.as_deref(),
                    event.workflow_node_id.as_deref(),
                    event.machine_id.as_deref(),
                    event.repo_root.as_deref(),
                    event.worktree_path.as_deref(),
                    event.content.as_deref(),
                    event.content_ref.as_deref(),
                    record.metadata_text.as_str(),
                    record.merge_key.as_deref(),
                    record.event_json.as_str(),
                ],
            )?;
            if inserted > 0 {
                public_history::write_public_batch(&transaction, &[event], projector)?;
            }
            transaction.commit()?;
            return Ok(Some(event.clone()));
        }
        transaction.commit()?;
        return Ok(None);
    };
    let existing: HistoryEvent = serde_json::from_str(&existing_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let mut replacement = HistoryEvent::transcript(existing.sequence, entry, context.clone());
    replacement.event_id = existing.event_id.clone();
    replacement.sequence = existing.sequence;
    if newest {
        replacement.keep_attribution_of(&existing);
    }
    let event_json = serde_json::to_string(&replacement)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    let metadata_text = searchable_metadata(&replacement);
    transaction.execute(
        "UPDATE history_events
         SET timestamp_ms = ?2,
             kind = ?3,
             session_id = ?4,
             agent_id = ?5,
             provider = ?6,
             model = ?7,
             turn_id = ?8,
             prompt_id = ?9,
             provider_run_id = ?10,
             workflow_id = ?11,
             workflow_run_id = ?12,
             workflow_node_id = ?13,
             machine_id = ?14,
             repo_root = ?15,
             worktree_path = ?16,
             content = ?17,
             content_ref = ?18,
             metadata_text = ?19,
             merge_key = ?20,
             event_json = ?21
         WHERE event_id = ?1",
        params![
            replacement.event_id.as_str(),
            replacement.timestamp_ms as i64,
            history_event_kind_key(replacement.kind),
            replacement.session_id.as_deref(),
            replacement.agent_id.as_deref(),
            replacement.provider.as_deref(),
            replacement.model.as_deref(),
            replacement.turn_id.as_deref(),
            replacement.prompt_id.as_deref(),
            replacement.provider_run_id.as_deref(),
            replacement.workflow_id.as_deref(),
            replacement.workflow_run_id.as_deref(),
            replacement.workflow_node_id.as_deref(),
            replacement.machine_id.as_deref(),
            replacement.repo_root.as_deref(),
            replacement.worktree_path.as_deref(),
            replacement.content.as_deref(),
            replacement.content_ref.as_deref(),
            metadata_text,
            history_event_merge_key(&replacement),
            event_json,
        ],
    )?;
    public_history::write_public_document(&transaction, &replacement, projector)?;
    transaction.commit()?;
    Ok(Some(replacement))
}

fn commit_archive_items(
    connection: &mut Connection,
    items: &[(String, String, Option<String>)],
) -> rusqlite::Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let now = unix_epoch_ms() as i64;
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let mut stmt = transaction.prepare(
            "INSERT INTO history_archive_outbox (
                event_id,
                event_json,
                attempts,
                last_error,
                archived_at_ms,
                created_at_ms,
                updated_at_ms
            ) VALUES (?1, ?2, 0, NULL, NULL, ?3, ?3)
             ON CONFLICT(event_id) DO UPDATE SET
                 event_json = excluded.event_json,
                 attempts = 0,
                 last_error = NULL,
                 updated_at_ms = excluded.updated_at_ms
             WHERE history_archive_outbox.archived_at_ms IS NULL",
        )?;
        for (event_id, event_json, _) in items {
            stmt.execute(params![event_id.as_str(), event_json.as_str(), now])?;
        }
    }
    transaction.commit()
}
