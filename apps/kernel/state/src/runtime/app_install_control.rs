// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Retained installation work, advanced by the existing kernel pump. The task
//! set owns every slow operation; no task retains KernelRuntimeState/AppControl,
//! except the one idle-worker eviction, which holds it only while it runs.
pub mod dev_push;
mod jobs;
pub mod pump;
pub mod requests;
mod selection;
#[cfg(test)]
mod tests;

use crate::{
    durable_state::{
        app_installation_operations::{
            InstallApprovalChallenge, InstallOperation, InstallOperationError, InstallPhase,
            InstallReviewDisposition, OPEN_UPDATE_QUESTIONS, UNFINISHED_INSTALLS,
        },
        DurableKernelStateStore,
    },
    runtime::{
        app_lifecycle::AppLifecycleService,
        app_operation_budget::AppOperationBudget,
        app_package_preparation::AppPackagePreparation,
        client_app_views::HandoffSlotHandle,
        state::{KernelRuntimeState, PendingInteractionResolution},
    },
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{oneshot, Semaphore},
    task::{Id, JoinSet},
};

/// Every operation the store admits has a place, so a waiting question never hides an install.
const OWNERS: usize = (UNFINISHED_INSTALLS + OPEN_UPDATE_QUESTIONS) as usize;
const JOBS: usize = 4;
const RETRY: Duration = Duration::from_millis(500);
/// How the id of every question about an App install or update begins.
pub(crate) const QUESTION_PREFIX: &str = "app_install_";
type Key = (String, String);
#[derive(Clone)]
pub struct AppInstallControl(Arc<Inner>);
struct Inner {
    shared: Arc<Shared>,
    state: Mutex<State>,
    pumping: AtomicBool,
    shutdown: Mutex<()>,
    stopped: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    request_checkpoint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}
struct Shared {
    store: DurableKernelStateStore,
    preparation: AppPackagePreparation,
    admission: Arc<Semaphore>,
    lifecycle: AppLifecycleService,
    handoff: HandoffSlotHandle,
    committed_requests: Arc<Mutex<Vec<Key>>>,
    #[cfg(any(test, feature = "test-support"))]
    after_handoff_checkpoint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}
struct State {
    entries: BTreeMap<Key, Entry>,
    tasks: JoinSet<(Key, jobs::Result)>,
    requests: JoinSet<()>,
    /// At most one idle-worker eviction, off the kernel tick.
    eviction: JoinSet<()>,
    task_keys: BTreeMap<Id, Key>,
    job_cursor: Option<Key>,
    scan_next: Instant,
    scan_cursor: Option<Key>,
    scanning: bool,
}
impl Default for State {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            tasks: JoinSet::new(),
            requests: JoinSet::new(),
            eviction: JoinSet::new(),
            task_keys: BTreeMap::new(),
            job_cursor: None,
            scan_next: Instant::now(),
            scan_cursor: None,
            scanning: false,
        }
    }
}
struct Entry {
    cancelled: Arc<AtomicBool>,
    step: Step,
    busy: bool,
    next: Instant,
    /// The approval prompt could not be shown; logged once until it is.
    prompt_refused: bool,
    /// The first start met the live-worker limit; logged once.
    waited_for_slot: bool,
}
enum Step {
    Work,
    Waiting {
        session: String,
        challenge: Arc<InstallApprovalChallenge>,
        receiver: oneshot::Receiver<PendingInteractionResolution>,
    },
    Decide {
        challenge: Arc<InstallApprovalChallenge>,
        accepted: bool,
        deadline: Instant,
    },
    Start,
    Stop,
    Fail(&'static str),
    Done,
}
impl Entry {
    fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            step: Step::Work,
            busy: false,
            next: Instant::now(),
            prompt_refused: false,
            waited_for_slot: false,
        }
    }
}
impl AppInstallControl {
    pub fn new(
        store: DurableKernelStateStore,
        preparation: AppPackagePreparation,
        admission: Arc<Semaphore>,
        lifecycle: AppLifecycleService,
        handoff: HandoffSlotHandle,
    ) -> Self {
        Self::new_with_committed_requests(
            store,
            preparation,
            admission,
            lifecycle,
            handoff,
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    pub fn new_with_committed_requests(
        store: DurableKernelStateStore,
        preparation: AppPackagePreparation,
        admission: Arc<Semaphore>,
        lifecycle: AppLifecycleService,
        handoff: HandoffSlotHandle,
        committed_requests: Arc<Mutex<Vec<Key>>>,
    ) -> Self {
        Self(Arc::new(Inner {
            shared: Arc::new(Shared {
                store,
                preparation,
                admission,
                lifecycle,
                handoff,
                committed_requests,
                #[cfg(any(test, feature = "test-support"))]
                after_handoff_checkpoint: Mutex::new(None),
            }),
            state: Mutex::new(State::default()),
            pumping: AtomicBool::new(false),
            shutdown: Mutex::new(()),
            stopped: Arc::new(AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-support"))]
            request_checkpoint: Mutex::new(None),
        }))
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_after_handoff_checkpoint(
        &self,
        checkpoint: Option<Arc<dyn Fn() + Send + Sync>>,
    ) {
        *self
            .0
            .shared
            .after_handoff_checkpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = checkpoint;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn run_start_job_for_test(
        &self,
        owner: &str,
        request_id: &str,
    ) -> std::result::Result<(), &'static str> {
        let cancelled = Arc::new(AtomicBool::new(false));
        match jobs::run(
            self.0.shared.clone(),
            (owner.to_owned(), request_id.to_owned()),
            cancelled,
            jobs::Job::Start,
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(jobs::Error::Busy) => Err("busy"),
            Err(jobs::Error::LiveLimit) => Err("live_limit"),
            Err(jobs::Error::Failed(code)) => Err(code),
            Err(jobs::Error::Storage) => Err("storage"),
            Err(jobs::Error::Unknown) => Err("unknown"),
        }
    }

    pub(crate) fn notify(&self, key: Key) {
        if self.0.stopped.load(Ordering::Acquire) {
            return;
        }
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.0.stopped.load(Ordering::Acquire) {
            return;
        }
        if state.entries.len() < OWNERS {
            state.entries.entry(key).or_insert_with(Entry::new);
        }
    }
    fn cancel_admission(&self, key: &Key) {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = state.entries.get(key) {
            entry.cancelled.store(true, Ordering::Release);
        }
    }
    fn cancelled(&self, key: Key, has_stage: bool) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.0.stopped.load(Ordering::Acquire) {
            return;
        }
        if state.entries.len() >= OWNERS && !state.entries.contains_key(&key) {
            return;
        }
        let entry = state.entries.entry(key).or_insert_with(Entry::new);
        entry.cancelled.store(true, Ordering::Release);
        entry.step = if has_stage { Step::Stop } else { Step::Done };
        entry.next = Instant::now();
    }
    /// Called on retained blocking shutdown ownership before runtime teardown.
    /// Cancellation of its caller cannot detach the verification/writer tasks.
    pub fn shutdown_blocking(&self, runtime: tokio::runtime::Handle) {
        self.0.stopped.store(true, Ordering::Release);
        let _shutdown = self
            .0
            .shutdown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = std::mem::take(
            &mut *self
                .0
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let answers = pump::answers_given(&mut state);
        for entry in state.entries.values() {
            entry.cancelled.store(true, Ordering::Release);
        }
        // Dropping receivers invokes the generic interaction abandonment path.
        state.entries.clear();
        runtime.block_on(async {
            while state.requests.join_next().await.is_some() {}
            while state.eviction.join_next().await.is_some() {}
            while state.tasks.join_next().await.is_some() {}
        });
        // An answer that no pass has stored yet is stored now: nobody is asked twice after a restart.
        // One that a finished task stored already is refused here, because its question is closed.
        let deadline = Instant::now() + pump::DECISION_LIMIT;
        for (challenge, accepted) in answers {
            let limit = AppOperationBudget::from_supervisor(move || Instant::now() >= deadline);
            let _ = self
                .0
                .shared
                .store
                .decide_app_install(challenge, accepted, limit);
        }
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in state.entries.values() {
            entry.cancelled.store(true, Ordering::Release);
        }
        // Production drains explicitly. Any last-resort abort cannot cancel an
        // already started blocking verifier; it retains its own permit/leases.
        state.tasks.abort_all();
        state.requests.abort_all();
        state.eviction.abort_all();
    }
}
