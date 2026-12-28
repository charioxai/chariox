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

// Keep clock reads off the SQLite hot path. Only an observed advance
// grants another interval. Enqueuing work or timing out never does.
struct Silence<'a> {
    health: &'a DurableWriterHealth,
    observed: u64,
    since: Instant,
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
            since: Instant::now(),
            limit,
        }
    }

    fn remaining(&mut self) -> Duration {
        let progress = self.health.progress.load(Ordering::Acquire);
        if progress != self.observed {
            self.observed = progress;
            self.since = Instant::now();
        }
        self.limit.saturating_sub(self.since.elapsed())
    }
}

impl DurableStateWriter {
    pub fn await_response<T>(&self, receiver: Receiver<T>) -> Result<T, &'static str> {
        self.health.await_response(receiver)
    }

    pub(super) fn join_while_progressing(&self) -> Result<(), DaemonError> {
        let mut worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut silence = Silence::new(&self.health);
        let mut pause = Duration::from_millis(1);
        while worker.as_ref().is_some_and(|thread| !thread.is_finished()) {
            if self.health.reply_timed_out.load(Ordering::Acquire) || silence.remaining().is_zero()
            {
                self.health.reply_timed_out.store(true, Ordering::Release);
                self.health.stop_uncertain("durable_state.shutdown_timeout");
                return Err(fenced_writer_error());
            }
            std::thread::sleep(pause);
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
            match wait_for_writer_reply(receiver, remaining.min(interval)) {
                Err(mpsc::RecvTimeoutError::Timeout) => (),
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
                self.reply_timed_out.store(true, Ordering::Release);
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
