//! MP-08 / MP-10: ordered, bounded handoff to the existing transcript writer.
use super::*;
use std::sync::Mutex as StdMutex;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

type PreparedHistory = Vec<super::prompt_transcript_owned_state::PreparedHistoryEntry>;
type HistoryJob = JoinHandle<Result<(), DaemonError>>;
struct RefusedBatch {
    batch: super::prompt_transcript_owned_state::TranscriptBatch,
    leased: bool,
}

#[derive(Clone, Default)]
struct HistoryRun {
    tail: Arc<tokio::sync::Mutex<Option<HistoryJob>>>,
    refused: Arc<StdMutex<Option<RefusedBatch>>>,
}

impl HistoryRun {
    fn has_refusal(&self) -> bool {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    fn has_leased_refusal(&self) -> bool {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|refused| refused.leased)
    }

    // Only the ordered writer or a flush holding the run gate calls this.
    // Retry just the refused transaction, with the original protected rows.
    fn write(
        &self,
        owned: &KernelRuntimeOwnedState,
        entries: PreparedHistory,
        leased: bool,
    ) -> Result<(), DaemonError> {
        let (mut batch, prev_leased) = self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .map_or_else(
                || {
                    (
                        super::prompt_transcript_owned_state::TranscriptBatch::default(),
                        false,
                    )
                },
                |refused| (refused.batch, refused.leased),
            );
        let retain_leased = leased || prev_leased;
        owned.prepare_transcript_batch(&mut batch, entries);
        let result = owned.write_transcript_batch(&mut batch, true, retain_leased);
        if matches!(result, Err(DaemonError::StorageFull { .. }))
            || (result.is_err() && retain_leased && !batch.events.is_empty())
        {
            *self
                .refused
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RefusedBatch {
                batch,
                leased: retain_leased,
            });
        }
        result
    }
}
const MAX_PENDING_HISTORY_BATCHES: usize = 64;

#[cfg(any(test, feature = "test-support"))]
type HistoryWriteProbeKey = (std::path::PathBuf, String);
#[cfg(any(test, feature = "test-support"))]
static HISTORY_WRITE_PROBES: std::sync::OnceLock<
    StdMutex<BTreeMap<HistoryWriteProbeKey, std::sync::Weak<ProviderHistoryWriteProbe>>>,
> = std::sync::OnceLock::new();
#[cfg(any(test, feature = "test-support"))]
pub struct ProviderHistoryWriteProbe {
    key: HistoryWriteProbeKey,
    pub reached: tokio::sync::Notify,
    pub resume: Arc<tokio::sync::Notify>,
    enabled: std::sync::atomic::AtomicBool,
    pub entered: std::sync::atomic::AtomicBool,
    pub released: std::sync::atomic::AtomicBool,
    pub released_signal: tokio::sync::Notify,
    writer_job_id: StdMutex<Option<tokio::task::Id>>,
    dependent_job_ids: StdMutex<Vec<tokio::task::Id>>,
    selected_tail: StdMutex<Option<(tokio::task::Id, tokio::task::Id)>>,
    pump_abort: StdMutex<Option<PumpAbortObservation>>,
    pub finisher_task_id: StdMutex<Option<tokio::task::Id>>,
    pub flush_selected: tokio::sync::Notify,
    pub selected_blocked_tail: std::sync::atomic::AtomicBool,
}
#[cfg(any(test, feature = "test-support"))]
struct PumpAbortObservation {
    task_id: tokio::task::Id,
    prompt_id: String,
    flushing: bool,
}

#[cfg(any(test, feature = "test-support"))]
pub struct ObservedPumpAbort(Arc<ProviderHistoryWriteProbe>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for ObservedPumpAbort {
    fn drop(&mut self) {
        if let Some(pump) = self.0.pump_abort.lock().unwrap().as_mut() {
            pump.flushing = false;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ProviderHistoryWriteProbe {
    pub fn bind_pump_abort(&self, task_id: tokio::task::Id, prompt_id: &str) {
        *self.pump_abort.lock().unwrap() = Some(PumpAbortObservation {
            task_id,
            prompt_id: prompt_id.into(),
            flushing: false,
        });
    }

    pub fn selected_history_tail(
        &self,
    ) -> Option<(tokio::task::Id, tokio::task::Id, tokio::task::Id)> {
        let writer = (*self.writer_job_id.lock().unwrap())?;
        let (finisher, tail) = (*self.selected_tail.lock().unwrap())?;
        Some((writer, finisher, tail))
    }
}
#[cfg(any(test, feature = "test-support"))]
impl Drop for ProviderHistoryWriteProbe {
    fn drop(&mut self) {
        let mut probes = HISTORY_WRITE_PROBES
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if probes
            .get(&self.key)
            .is_some_and(|probe| std::ptr::eq(probe.as_ptr(), self))
        {
            probes.remove(&self.key);
        }
    }
}
#[cfg(any(test, feature = "test-support"))]
fn history_write_probe_for_test(
    owned: &KernelRuntimeOwnedState,
    entries: &PreparedHistory,
) -> Option<Arc<ProviderHistoryWriteProbe>> {
    let probes = HISTORY_WRITE_PROBES.get()?;
    let run = entries.first()?.context.provider_run_id.as_deref()?;
    let key = (
        owned.operational_history_store.path().to_path_buf(),
        run.to_string(),
    );
    probes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .and_then(std::sync::Weak::upgrade)
}

#[cfg(any(test, feature = "test-support"))]
fn observe_selected_history_tail_for_test(job: &HistoryJob) {
    let Some(task_id) = tokio::task::try_id() else {
        return;
    };
    let Some(probes) = HISTORY_WRITE_PROBES.get() else {
        return;
    };
    // Drop the registry guard before upgrading/dropping a probe: its Drop unregisters itself.
    let probes: Vec<_> = probes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    for weak in probes {
        let Some(probe) = weak.upgrade() else {
            continue;
        };
        let expected_task = *probe
            .finisher_task_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let waits_on_blocked_writer = probe
            .dependent_job_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&job.id());
        let bound_pump_is_finishing = probe
            .pump_abort
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|pump| pump.task_id == task_id && pump.flushing);
        // The finisher may select the tail a moment before the writer reaches its gate: the write
        // is not done either way, and a finisher selects only once.
        if (expected_task == Some(task_id) || bound_pump_is_finishing)
            && waits_on_blocked_writer
            && !probe.released.load(std::sync::atomic::Ordering::Acquire)
        {
            *probe.selected_tail.lock().unwrap() = Some((task_id, job.id()));
            probe
                .selected_blocked_tail
                .store(true, std::sync::atomic::Ordering::Release);
            probe.flush_selected.notify_one();
        }
    }
}
#[derive(Clone)]
pub struct ProviderHistoryAppends {
    tails: Arc<StdMutex<BTreeMap<String, HistoryRun>>>,
    capacity: Arc<Semaphore>,
}
impl Default for ProviderHistoryAppends {
    fn default() -> Self {
        Self {
            tails: Arc::default(),
            capacity: Arc::new(Semaphore::new(MAX_PENDING_HISTORY_BATCHES)),
        }
    }
}
pub struct ProviderHistoryLease {
    run: HistoryRun,
    tail: tokio::sync::OwnedMutexGuard<Option<HistoryJob>>,
    permit: tokio::sync::OwnedSemaphorePermit,
}
impl ProviderHistoryAppends {
    async fn reserve(&self, run_id: &str) -> Result<ProviderHistoryLease, DaemonError> {
        let permit = self
            .capacity
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| history_task_error(e.to_string()))?;
        let gate = self
            .tails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(run_id.into())
            .or_default()
            .clone();
        let tail = gate.tail.clone().lock_owned().await;
        Ok(ProviderHistoryLease {
            run: gate,
            tail,
            permit,
        })
    }
    fn enqueue(
        owned: KernelRuntimeOwnedState,
        entries: PreparedHistory,
        mut lease: ProviderHistoryLease,
    ) {
        #[cfg(any(test, feature = "test-support"))]
        let write_probe = history_write_probe_for_test(&owned, &entries);
        let previous = lease.tail.take();
        #[cfg(any(test, feature = "test-support"))]
        let previous_job_id = previous.as_ref().map(|previous| previous.id());
        let permit = lease.permit;
        let run = lease.run;
        #[cfg(any(test, feature = "test-support"))]
        let job_probe = write_probe.clone();
        let job = tokio::spawn(async move {
            let previous_error = match previous {
                Some(mut previous) => await_history_job(&mut previous).await.err(),
                None => None,
            };
            #[cfg(any(test, feature = "test-support"))]
            if let Some(probe) = write_probe {
                if probe
                    .enabled
                    .swap(false, std::sync::atomic::Ordering::AcqRel)
                {
                    probe
                        .entered
                        .store(true, std::sync::atomic::Ordering::Release);
                    probe.reached.notify_one();
                    probe.resume.notified().await;
                    probe
                        .released
                        .store(true, std::sync::atomic::Ordering::Release);
                    probe.released_signal.notify_one();
                }
            }
            let leased = entries
                .first()
                .and_then(|item| item.context.provider_run_id.as_deref())
                .is_some_and(|run_id| owned.provider_run_projection.is_leased_provider_run(run_id));
            let run_for_write = run.clone();
            let current =
                tokio::task::spawn_blocking(move || run_for_write.write(&owned, entries, leased))
                    .await
                    .map_err(|e| history_task_error(e.to_string()));
            drop(permit);
            current??;
            // A successful successor included its predecessor's refused rows.
            match previous_error {
                None | Some(DaemonError::StorageFull { .. }) => Ok(()),
                Some(_) if leased && !run.has_refusal() => Ok(()),
                Some(error) => Err(error),
            }
        });
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = job_probe {
            let mut writer_job = probe
                .writer_job_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut dependent_jobs = probe
                .dependent_job_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if writer_job.is_none() {
                *writer_job = Some(job.id());
                dependent_jobs.push(job.id());
            } else if previous_job_id.is_some_and(|previous| dependent_jobs.contains(&previous)) {
                // The selected tail may await an earlier gated append. Retain
                // its actual enqueue dependency; never count an unrelated job.
                dependent_jobs.push(job.id());
            }
        }
        *lease.tail = Some(job);
    }

    fn with_refusal<T>(
        &self,
        run_id: &str,
        inspect: impl FnOnce(&[crate::history::HistoryEvent]) -> T,
    ) -> Option<T> {
        let run = self
            .tails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned()?;
        let refused = run
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        refused
            .as_ref()
            .map(|refused| inspect(&refused.batch.events))
    }

    pub(super) fn refused_prompt_id(&self, run_id: &str) -> Option<String> {
        self.with_refusal(run_id, |events| {
            events
                .iter()
                .rev()
                .filter(|e| e.provider_run_id.as_deref() == Some(run_id))
                .find_map(|e| e.prompt_id.clone())
        })
        .flatten()
    }

    pub(super) fn refused_answer(
        &self,
        run_id: &str,
        prompt_id: &str,
    ) -> super::provider_storage_recovery::Recovery {
        self.with_refusal(run_id, |events| {
            super::provider_storage_recovery::Recovery::from_events(events, run_id, prompt_id)
        })
        .unwrap_or_default()
    }

    pub(super) fn has_refusal(&self, run_id: &str) -> bool {
        self.tails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .is_some_and(HistoryRun::has_refusal)
    }

    async fn flush_run(
        &self,
        run_id: &str,
        owned: Option<&KernelRuntimeOwnedState>,
    ) -> Result<(), DaemonError> {
        let gate = self
            .tails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned();
        if let Some(gate) = gate {
            // A producer cannot overtake this barrier while its tail is awaited.
            let mut tail = gate.tail.lock().await;
            // Only the provider pump retries a refused transaction. A reader
            // fences earlier appends, then reads the committed prefix (except
            // for leased runs, where refused output must stay an error until saved).
            if let Some(owned) = owned.filter(|_| tail.is_none() && gate.has_refusal()) {
                let owned = owned.clone();
                let run = gate.clone();
                *tail = Some(tokio::task::spawn_blocking(move || {
                    run.write(&owned, Vec::new(), false)
                }));
            }
            if let Some(job) = tail.as_mut() {
                // Keep the handle in the gate across await: cancellation of a
                // flush must not detach the write from its ordered successor.
                let result = await_history_job(job).await;
                tail.take();
                match result {
                    Err(DaemonError::StorageFull { .. })
                        if owned.is_none() && gate.has_refusal() && !gate.has_leased_refusal() => {}
                    other => other?,
                }
            } else if owned.is_none() && gate.has_leased_refusal() {
                return Err(history_task_error(
                    "Could not save leased worker output. Check disk space before retrying.".into(),
                ));
            }
        }
        Ok(())
    }
    pub async fn flush_all(&self) -> Result<(), DaemonError> {
        let gates = self
            .tails
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut first_error = None;
        for gate in gates {
            let mut tail = gate.tail.lock().await;
            if let Some(job) = tail.as_mut() {
                let result = await_history_job(job).await;
                tail.take();
                if let Err(e) = result {
                    first_error.get_or_insert(e);
                }
            } else if gate.has_leased_refusal() {
                first_error.get_or_insert(history_task_error(
                    "Could not save leased worker output. Check disk space before retrying.".into(),
                ));
            } else if gate.has_refusal() {
                first_error.get_or_insert(DaemonError::StorageFull { volume: None });
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}
async fn await_history_job(job: &mut HistoryJob) -> Result<(), DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    observe_selected_history_tail_for_test(job);
    job.await.map_err(|e| history_task_error(e.to_string()))?
}
fn history_task_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "append provider output history",
        message,
    }
}
impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_provider_history_write_for_test(
        &self,
        run_id: &str,
    ) -> Arc<ProviderHistoryWriteProbe> {
        let key = (
            self.owned.operational_history_store.path().to_path_buf(),
            run_id.to_string(),
        );
        let probe = Arc::new(ProviderHistoryWriteProbe {
            key: key.clone(),
            reached: tokio::sync::Notify::new(),
            resume: Arc::new(tokio::sync::Notify::new()),
            enabled: std::sync::atomic::AtomicBool::new(true),
            entered: std::sync::atomic::AtomicBool::new(false),
            released: std::sync::atomic::AtomicBool::new(false),
            released_signal: tokio::sync::Notify::new(),
            writer_job_id: StdMutex::new(None),
            dependent_job_ids: StdMutex::new(Vec::new()),
            selected_tail: StdMutex::new(None),
            pump_abort: StdMutex::new(None),
            finisher_task_id: StdMutex::new(None),
            flush_selected: tokio::sync::Notify::new(),
            selected_blocked_tail: std::sync::atomic::AtomicBool::new(false),
        });
        let mut probes = HISTORY_WRITE_PROBES
            .get_or_init(|| StdMutex::new(BTreeMap::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            probes
                .get(&key)
                .is_none_or(|probe| probe.strong_count() == 0),
            "one history-write gate per runtime and exact run"
        );
        probes.insert(key, Arc::downgrade(&probe));
        probe
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_pump_abort_flush(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
    ) -> Option<ObservedPumpAbort> {
        let task_id = tokio::task::try_id()?;
        let key = (
            self.owned.operational_history_store.path().to_path_buf(),
            dispatch.provider_run_id.clone(),
        );
        let weak = HISTORY_WRITE_PROBES
            .get()?
            .lock()
            .unwrap()
            .get(&key)?
            .clone();
        let probe = weak.upgrade()?;
        {
            let mut binding = probe.pump_abort.lock().unwrap();
            let pump = binding
                .as_mut()
                .filter(|pump| pump.task_id == task_id && pump.prompt_id == dispatch.prompt_id)?;
            self.owned.cancelling_prompt_for_abort(
                &dispatch.session_id,
                &dispatch.provider_run_id,
                &dispatch.prompt_id,
            )?;
            pump.flushing = true;
        }
        Some(ObservedPumpAbort(probe))
    }

    pub async fn reserve_provider_history(
        &self,
        run_id: &str,
        has_entries: bool,
    ) -> Result<Option<ProviderHistoryLease>, DaemonError> {
        if has_entries {
            self.provider_history_appends
                .reserve(run_id)
                .await
                .map(Some)
        } else {
            Ok(None)
        }
    }
    pub fn enqueue_provider_history(
        &self,
        entries: PreparedHistory,
        lease: Option<ProviderHistoryLease>,
    ) {
        if let Some(lease) = lease {
            ProviderHistoryAppends::enqueue(self.owned.clone(), entries, lease);
        }
    }
    pub async fn flush_session_provider_history(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        let runs = self.owned.provider_store.run_ids_for_session(session_id);
        futures_util::future::try_join_all(
            runs.iter()
                .map(|run| self.provider_history_appends.flush_run(run, None)),
        )
        .await?;
        Ok(())
    }
    pub async fn flush_provider_history(&self, run_id: &str) -> Result<(), DaemonError> {
        self.provider_history_appends
            .flush_run(run_id, Some(&self.owned))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn row2840_a_second_release_still_sees_the_refused_history_write() {
        let appends = ProviderHistoryAppends::default();
        let mut lease = appends.reserve("run").await.unwrap();
        *lease
            .run
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RefusedBatch {
            batch: super::super::prompt_transcript_owned_state::TranscriptBatch::default(),
            leased: true,
        });
        *lease.tail = Some(tokio::spawn(async {
            Err(DaemonError::StorageFull { volume: None })
        }));
        drop(lease);
        // Leased refusals must fail on both session-flush (owned = None) and flush_all,
        // even after the first job is awaited, until the refused batch is actually saved.
        assert!(appends.flush_run("run", None).await.is_err());
        assert!(appends.flush_all().await.is_err());
        assert!(appends.flush_run("run", None).await.is_err());

        // Non-leased StorageFull refusals keep #4765's reader-friendly session-flush behavior.
        let mut local = appends.reserve("local-run").await.unwrap();
        *local
            .run
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(RefusedBatch {
            batch: super::super::prompt_transcript_owned_state::TranscriptBatch::default(),
            leased: false,
        });
        *local.tail = Some(tokio::spawn(async {
            Err(DaemonError::StorageFull { volume: None })
        }));
        drop(local);
        assert!(appends.flush_run("local-run", None).await.is_ok());
        assert!(appends.flush_all().await.is_err());
    }

    #[tokio::test]
    async fn cancelled_history_flush_preserves_the_ordered_tail() {
        let appends = ProviderHistoryAppends::default();
        let release = Arc::new(tokio::sync::Notify::new());
        let ready = release.clone();
        let mut lease = appends.reserve("run").await.unwrap();
        *lease.tail = Some(tokio::spawn(async move {
            ready.notified().await;
            Ok(())
        }));
        drop(lease);
        let flushing = appends.clone();
        let flush = tokio::spawn(async move { flushing.flush_run("run", None).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        flush.abort();
        assert!(flush.await.unwrap_err().is_cancelled());
        let lease = appends.reserve("run").await.unwrap();
        assert!(
            lease.tail.is_some(),
            "cancelled flush lost the pending write"
        );
        drop(lease);
        release.notify_one();
        appends.flush_run("run", None).await.unwrap();
    }

    #[tokio::test]
    async fn history_reservations_apply_bounded_backpressure() {
        let appends = ProviderHistoryAppends::default();
        let mut leases = Vec::new();
        for index in 0..MAX_PENDING_HISTORY_BATCHES {
            leases.push(appends.reserve(&format!("run-{index}")).await.unwrap());
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(20), appends.reserve("overflow"))
                .await
                .is_err()
        );
        leases.pop();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), appends.reserve("overflow"))
                .await
                .is_ok()
        );
    }
}
