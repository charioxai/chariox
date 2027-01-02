//! Fatal writer admission and joined shutdown for uncertain workflow scheduling.
use super::*;

impl DurableKernelStateStore {
    pub fn require_writer_healthy(&self) -> Result<(), DaemonError> {
        self.writer.require_healthy()
    }

    /// Blocking fatal shutdown, not transient write cancellation. Previously
    /// executing commits may finish. Only success proves the writer stopped and no
    /// queued or subsequent request can commit afterward. Restart reloads durable
    /// workflow/prompt intents before admitting new work. A full disk is not a
    /// reason to fence: its failed commits did not commit (see `storage_full`).
    #[track_caller]
    pub fn fence_writer(&self) -> Result<(), DaemonError> {
        self.writer
            .health
            .stop_uncertain(&std::panic::Location::caller().to_string());
        self.writer
            .sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.writer.join_while_progressing()
    }
}

/// Silence since the last dispatch or SQLite progress, independent of
/// shorter cancellable inbox requests. Long rewrites have no total deadline.
const STATE_SILENCE_LIMIT: Duration = Duration::from_secs(120);
const RECOVERY_RESTART_RETRY_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecoveryRestartRefusal {
    Retry(String),
    Stop(String),
}

#[cfg(test)]
pub(super) struct RecoveryRestartHook(
    pub(super) Arc<dyn Fn() -> Result<(), RecoveryRestartRefusal> + Send + Sync>,
);

#[cfg(test)]
impl std::fmt::Debug for RecoveryRestartHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryRestartHook(..)")
    }
}

#[cfg(any(unix, test))]
fn classify_hot_reload_refusal(reason: &str) -> RecoveryRestartRefusal {
    if reason.contains("hot reload is unavailable")
        || reason.contains("already stopping")
        || reason.contains("program path is unknown")
    {
        RecoveryRestartRefusal::Stop(reason.to_string())
    } else {
        RecoveryRestartRefusal::Retry(reason.to_string())
    }
}

// Keep clock reads off the SQLite hot path and count only waited slices, so a
// whole-process freeze (SIGSTOP / container pause) never exhausts the silence
// limit before the writer thread gets to run. Only an observed progress advance
// resets the silence counter. Enqueuing work or timing out never does.
struct Silence<'a> {
    health: &'a DurableWriterHealth,
    observed: u64,
    waited: Duration,
    limit: Duration,
}

impl<'a> Silence<'a> {
    fn new(health: &'a DurableWriterHealth) -> Self {
        let limit = STATE_SILENCE_LIMIT;
        #[cfg(test)]
        let limit = health.test_reply_limit.get().copied().unwrap_or(limit);
        Self {
            health,
            observed: health.progress.load(Ordering::Acquire),
            waited: Duration::ZERO,
            limit,
        }
    }

    fn remaining(&mut self) -> Duration {
        let progress = self.health.progress.load(Ordering::Acquire);
        if progress != self.observed {
            self.observed = progress;
            self.waited = Duration::ZERO;
        }
        self.limit.saturating_sub(self.waited)
    }

    fn credit_slice(&mut self, slice: Duration) {
        let progress = self.health.progress.load(Ordering::Acquire);
        if progress != self.observed {
            self.observed = progress;
            self.waited = Duration::ZERO;
        } else {
            self.waited = self.waited.saturating_add(slice);
        }
    }
}

impl DurableStateWriter {
    pub fn await_response<T>(&self, receiver: Receiver<T>) -> Result<T, &'static str> {
        let result = self.health.await_response(receiver);
        if self.health.reply_timed_out.load(Ordering::SeqCst) {
            self.sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if self.health.writer_exited.load(Ordering::SeqCst) {
                self.health.maybe_request_recovery_restart();
            }
        }
        result
    }

    pub(super) fn join_while_progressing(&self) -> Result<(), DaemonError> {
        let mut worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut silence = Silence::new(&self.health);
        let mut pause = Duration::from_millis(1);
        while worker.as_ref().is_some_and(|thread| !thread.is_finished()) {
            let remaining = silence.remaining();
            if self.health.reply_timed_out.load(Ordering::SeqCst) || remaining.is_zero() {
                self.health.reply_timed_out.store(true, Ordering::SeqCst);
                self.health.stop_uncertain("durable_state.shutdown_timeout");
                return Err(fenced_writer_error());
            }
            let slice = pause.min(remaining);
            std::thread::sleep(slice);
            silence.credit_slice(slice);
            pause = (pause * 2).min(Duration::from_millis(50));
        }
        if let Some(worker) = worker.take() {
            worker.join().map_err(|_| fenced_writer_error())?;
        }
        Ok(())
    }
}

impl DurableWriterHealth {
    pub(super) fn note_progress(&self) {
        self.progress.fetch_add(1, Ordering::Release);
    }

    pub(super) fn mark_writer_exited(self: &Arc<Self>) {
        self.writer_exited.store(true, Ordering::SeqCst);
        if self.reply_timed_out.load(Ordering::SeqCst) {
            self.maybe_request_recovery_restart();
        }
    }

    pub(super) fn maybe_request_recovery_restart(self: &Arc<Self>) {
        if self.closing.load(Ordering::Acquire) {
            return;
        }
        if self.recovery_restart_requested.swap(true, Ordering::AcqRel) {
            return;
        }
        let health = Arc::clone(self);
        // Spawn a separate thread so hot-reload shutdown can join the writer
        // thread without deadlocking.
        let _ = std::thread::Builder::new()
            .name("chariox-durable-recovery".to_string())
            .spawn(move || health.run_recovery_restart());
    }

    fn run_recovery_restart(&self) {
        #[cfg(test)]
        let retry_delay = self
            .test_recovery_retry_delay
            .get()
            .copied()
            .unwrap_or(RECOVERY_RESTART_RETRY_DELAY);
        #[cfg(not(test))]
        let retry_delay = RECOVERY_RESTART_RETRY_DELAY;
        loop {
            if self.closing.load(Ordering::Acquire) {
                return;
            }
            match self.try_request_recovery_restart() {
                Ok(()) => {
                    crate::logging::warn_with_fields(
                        "durable_state.writer",
                        "durable state writer finished after a silence timeout; kernel restart prepared to resume saving",
                        serde_json::json!({}),
                    );
                    return;
                }
                Err(RecoveryRestartRefusal::Stop(reason)) => {
                    crate::logging::warn_with_fields(
                        "durable_state.writer",
                        "durable state writer finished after a silence timeout, but automatic restart is unavailable",
                        serde_json::json!({ "reason": reason }),
                    );
                    return;
                }
                Err(RecoveryRestartRefusal::Retry(reason)) => {
                    crate::logging::warn_with_fields(
                        "durable_state.writer",
                        "durable state writer recovery restart deferred; retrying",
                        serde_json::json!({ "reason": reason }),
                    );
                    std::thread::sleep(retry_delay);
                }
            }
        }
    }

    fn try_request_recovery_restart(&self) -> Result<(), RecoveryRestartRefusal> {
        #[cfg(test)]
        if let Some(hook) = self.test_recovery_restart.get() {
            return (hook.0)();
        }
        #[cfg(unix)]
        {
            match crate::hot_reload::request_restart_from_thread(
                None,
                "durable state writer recovered after silence timeout".into(),
            ) {
                Ok(()) => Ok(()),
                Err(refusal) => Err(classify_hot_reload_refusal(&refusal.to_string())),
            }
        }
        #[cfg(not(unix))]
        {
            Err(RecoveryRestartRefusal::Stop(
                "hot reload is unavailable on this platform".into(),
            ))
        }
    }

    fn wait_while_progressing<T>(
        &self,
        receiver: &Receiver<T>,
    ) -> Result<T, mpsc::RecvTimeoutError> {
        let mut silence = Silence::new(self);
        let interval = (silence.limit / 4)
            .min(Duration::from_secs(1))
            .max(Duration::from_millis(1));
        loop {
            let remaining = silence.remaining();
            if remaining.is_zero() {
                return receiver.recv_timeout(Duration::ZERO);
            }
            let slice = remaining.min(interval);
            match wait_for_writer_reply(receiver, slice) {
                Err(mpsc::RecvTimeoutError::Timeout) => silence.credit_slice(slice),
                result => return result,
            }
        }
    }

    pub(super) fn await_response<T>(&self, receiver: Receiver<T>) -> Result<T, &'static str> {
        match self.wait_while_progressing(&receiver) {
            Ok(reply) => Ok(reply),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(
                "The state writer stopped before replying. Check the saved state before retrying.",
            ),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // A late fsync may still commit. Reject new work and let the existing
                // owner notice and restart recovery reconcile that one outcome.
                self.reply_timed_out.store(true, Ordering::SeqCst);
                self.stop_uncertain("durable_state.reply_timeout");
                Err("The state writer stopped making progress. The write may have committed. Check the disk, restart the kernel and check the saved state before retrying.")
            }
        }
    }

    /// A commit's outcome is unknown: take no more writes until a restart
    /// reloads authoritative state, and say so once, with where it happened.
    pub fn stop_uncertain(&self, source: &str) {
        self.fatal.store(true, Ordering::Release);
        if !self.stopped_uncertain.swap(true, Ordering::AcqRel) {
            crate::logging::error_with_fields(
                "durable_state.writer",
                "kernel durable writer stopped after a commit whose outcome is unknown; restart the kernel to recover",
                serde_json::json!({
                    "source": source,
                    "storage_full": self.storage_full_since_ms.load(Ordering::Acquire) != 0,
                }),
            );
        }
    }
}

/// Marks the writer stopped when its thread ends. Ending because the kernel closes is no news for
/// the owner; ending by a panic is a stop like any other, so it raises the same notice.
pub struct MarkStopped(pub Arc<DurableWriterHealth>);

impl Drop for MarkStopped {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.stop_uncertain("writer_panicked");
        } else {
            self.0.fatal.store(true, Ordering::Release);
        }
    }
}

pub fn fenced_writer_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "durable_state.fenced",
        message: "durable writer requires recovery before runtime admission".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::storage_full::DurableWriterCondition;

    #[test]
    fn a_writer_that_panicked_is_a_stop_the_owner_hears_about_but_a_closed_one_is_not() {
        for (panics, condition) in [
            (true, DurableWriterCondition::Stopped),
            (false, DurableWriterCondition::Writable),
        ] {
            let health = Arc::new(DurableWriterHealth::default());
            let held = MarkStopped(health.clone());
            let ended = std::thread::spawn(move || {
                let _held = held;
                assert!(!panics, "the writer's thread ends by a panic");
            })
            .join();
            assert_eq!(ended.is_err(), panics);
            assert!(health.fatal.load(Ordering::Acquire), "no more writes");
            assert_eq!(health.condition(), condition);
        }
    }

    #[test]
    fn row2841_silence_ignores_unwaited_clock_jump_before_any_slice_runs() {
        let health = DurableWriterHealth::default();
        health
            .test_reply_limit
            .set(Duration::from_millis(80))
            .unwrap();
        let mut silence = Silence::new(&health);
        // Simulate a frozen process (SIGSTOP / container pause) longer than the
        // silence limit before the waiter has actually waited any slice.
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(
            silence.remaining(),
            Duration::from_millis(80),
            "a process pause alone must not exhaust the silence limit before slices are waited"
        );
        silence.credit_slice(Duration::from_millis(40));
        assert_eq!(silence.remaining(), Duration::from_millis(40));
        // Any observed progress resets the waited slice budget.
        health.note_progress();
        assert_eq!(silence.remaining(), Duration::from_millis(80));
        silence.credit_slice(Duration::from_millis(40));
        silence.credit_slice(Duration::from_millis(40));
        assert!(
            silence.remaining().is_zero(),
            "waited slices without progress must exhaust the silence limit"
        );
    }

    #[test]
    fn fatal_fence_discards_queued_writes_and_waits_for_actual_writer_exit() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "chariox-writer-fence-{}-{}",
            std::process::id(),
            rand_suffix()
        )));
        fs::create_dir(&scratch.0).unwrap();
        let mut store = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();
        let (sender, receiver) = mpsc::sync_channel(16);
        let (release, blocked) = mpsc::channel();
        let health = Arc::new(DurableWriterHealth::default());
        let observed = health.clone();
        let path = store.path.clone();
        let worker = std::thread::spawn(move || {
            let connection = Connection::open(path).unwrap();
            // Deterministic held writer, with a timeout so an assertion failure
            // cannot leave this test's owner waiting forever during Drop.
            let _ = blocked.recv_timeout(Duration::from_secs(5));
            run_durable_writer(connection, receiver, observed);
        });
        store.writer = Arc::new(DurableStateWriter {
            sender: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
            health,
        });
        let mut replies = Vec::new();
        for index in 0..8 {
            let (response, reply) = mpsc::channel();
            store
                .writer
                .enqueue(DurableWriterRequest::Ordinary(DurableWriteRequest {
                    observation: None,
                    operation: DurableWriteOperation::Event {
                        event_id: format!("fenced-{index}"),
                        kind: "fence-test".into(),
                        subject_id: None,
                        timestamp_ms: 1,
                        payload_json: "{}".into(),
                    },
                    response,
                }))
                .unwrap();
            replies.push(reply);
        }
        let owned = store.clone();
        let fence = std::thread::spawn(move || owned.fence_writer());
        let deadline = Instant::now() + Duration::from_secs(2);
        while store.require_writer_healthy().is_ok() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(store.require_writer_healthy().is_err());
        assert!(!fence.is_finished());
        release.send(()).unwrap();
        fence.join().unwrap().unwrap();
        for reply in replies {
            assert!(matches!(
                reply.recv_timeout(Duration::from_secs(1)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
        }
        assert!(store
            .append_event("later", None, serde_json::json!({}))
            .is_err());
        let database = Connection::open(store.path()).unwrap();
        assert_eq!(
            database
                .query_row("SELECT count(*) FROM durable_state_events", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            0
        );
        drop(database);
        drop(store);
        // Fatal state is process-local. Restart reopens the authoritative state.
        let restarted = DurableKernelStateStore::open(scratch.0.join("kernel.db")).unwrap();
        restarted.require_writer_healthy().unwrap();
        restarted
            .append_event("after-recovery", None, serde_json::json!({}))
            .unwrap();
    }
}
