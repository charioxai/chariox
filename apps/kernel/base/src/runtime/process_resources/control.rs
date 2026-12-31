// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessControlTarget {
    Agent { agent_id: String },
    Process { process_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessControlOutcome {
    OutsideEnd,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProcessControlResult {
    pub outcome: ProcessControlOutcome,
    pub process_ids: Vec<String>,
}

pub enum WatchCommand {
    #[cfg(any(test, feature = "test-support"))]
    PauseSampling {
        reply: mpsc::SyncSender<Result<Vec<String>, String>>,
        resume: mpsc::Receiver<()>,
    },
    Shutdown,
    /// The owner ended; jobs that left it keep running under the watch until they end.
    Release,
    /// The memory policy chose this command (the root: the whole workload).
    MemoryStop {
        pid: u32,
        limit_bytes: u64,
        notice: String,
    },
    /// The command fills a nearly full disk: it ends with this reason.
    DiskStop {
        pid: u32,
        notice: String,
    },
    Stop {
        process_id: Option<String>,
        reply: mpsc::SyncSender<Result<Vec<String>, String>>,
    },
    /// Admission changed one of its commands: apply it now.
    Apply,
    /// Active work started (an agent turn or a terminal line): resume full cadence now.
    Wake,
    /// The owner took its result before its run's end was over: the watch
    /// takes the registered end further on its ticks
    /// (`ProcessDomain::finish_end_later`).
    FinishEnd(Arc<super::PendingEnd>),
    /// Memory exhaustion holds (`freeze`) or lets go of the workload's own
    /// process: a job is its own domain, so its whole cgroup freezes. `message`
    /// is what its stream, its agent and its pane are told.
    ExhaustFreeze {
        pid: u32,
        freeze: bool,
        command: String,
        message: String,
    },
    /// Start now: the user admits this waiting command whatever the room.
    StartNow {
        process_id: String,
        reply: mpsc::SyncSender<Result<Vec<String>, String>>,
    },
}

/// The monitor acknowledges between samples. Dropping the sender resumes it,
/// including when the test panics while arranging the ownership transition.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_sampling_for_key(key: &str) -> mpsc::Sender<()> {
    let (resume, resumed) = mpsc::channel();
    ask(key, |reply| WatchCommand::PauseSampling {
        reply,
        resume: resumed,
    })
    .expect("the sampler reaches its barrier");
    resume
}

/// Holds the registry of watches: whatever ends or lists processes waits for it.
#[cfg(any(test, feature = "test-support"))]
pub fn hold_registry_for_test() -> Box<dyn std::any::Any> {
    Box::new(registry().lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(any(test, feature = "test-support"))]
pub struct RegisteredObservationForTest {
    key: String,
    state: Arc<Mutex<Observation>>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct ObservationHoldForTest<'a>(#[allow(dead_code)] std::sync::MutexGuard<'a, Observation>);

#[cfg(any(test, feature = "test-support"))]
impl RegisteredObservationForTest {
    pub fn hold_state_for_test(&self) -> ObservationHoldForTest<'_> {
        ObservationHoldForTest(self.state.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn clear_wait_for_test(&self) {
        let mut observation = self.state.lock().unwrap_or_else(|e| e.into_inner());
        observation.frozen.clear();
        observation.admission.clear();
    }

    pub fn update_running_command_sample_for_test(
        &self,
        command: &str,
        sampled_at_ms: u64,
        age_ms: u64,
    ) {
        let mut observation = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sample) = observation.samples.first_mut() {
            sample.command = command.to_owned();
            sample.sampled_at_ms = sampled_at_ms;
            sample.age_ms = age_ms;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for RegisteredObservationForTest {
    fn drop(&mut self) {
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, state| !(key == &self.key && state.ptr_eq(&Arc::downgrade(&self.state))));
    }
}

/// Registers an observation with a paused process sample under `key` for lock-contention tests.
#[cfg(any(test, feature = "test-support"))]
pub fn register_paused_process_for_test(
    key: &str,
    listed: Option<(&str, SessionProcessOwner)>,
    pid: u32,
    command: &str,
) -> RegisteredObservationForTest {
    let now_ms = crate::session::unix_epoch_ms();
    let observation = Observation {
        listed: listed.map(|(session_id, owner)| projection::Listing {
            session_id: session_id.to_owned(),
            owner,
            opened_by: None,
        }),
        samples: vec![ProcessSample {
            process_id: format!("process-test-{pid}"),
            pid,
            command: command.to_owned(),
            resident_set_bytes: 0,
            cpu_millis: 0,
            disk_io_bytes: None,
            disk_written_bytes: None,
            deleted_open_bytes: 0,
            outlived: false,
            sampled_at_ms: now_ms,
            age_ms: 0,
        }],
        frozen: std::collections::BTreeMap::from([(pid, (now_ms, command.to_owned()))]),
        ..Observation::default()
    };
    let state = Arc::new(Mutex::new(observation));
    {
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.retain(|_, entry| entry.strong_count() > 0);
        reg.insert(key.to_owned(), Arc::downgrade(&state));
    }
    RegisteredObservationForTest {
        key: key.to_owned(),
        state,
    }
}

/// Registers an observation with one non-harness running command under `key` for tree-churn tests.
#[cfg(any(test, feature = "test-support"))]
pub fn register_running_command_for_test(
    key: &str,
    pid: u32,
    command: &str,
    sampled_at_ms: u64,
    age_ms: u64,
) -> RegisteredObservationForTest {
    let observation = Observation {
        samples: vec![ProcessSample {
            process_id: format!("process-test-{pid}"),
            pid,
            command: command.to_owned(),
            resident_set_bytes: 0,
            cpu_millis: 0,
            disk_io_bytes: None,
            disk_written_bytes: None,
            deleted_open_bytes: 0,
            outlived: false,
            sampled_at_ms,
            age_ms,
        }],
        commands: vec![pool::CommandUse {
            pid,
            deleted_open: 0,
            group: None,
            resident: 0,
            growth: 0,
            measured_growth: 0,
            steady_growth: 0,
            writes: 0,
            write_growth: 0,
            write_rate: 0,
            effective: pid,
            root: false,
        }],
        ..Observation::default()
    };
    let state = Arc::new(Mutex::new(observation));
    {
        let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.retain(|_, entry| entry.strong_count() > 0);
        reg.insert(key.to_owned(), Arc::downgrade(&state));
    }
    RegisteredObservationForTest {
        key: key.to_owned(),
        state,
    }
}

/// Whether the last look at `key` found this process, however long ago that was: a quiet run is
/// looked at every 15 seconds, so an old list says nothing against it. `stop_for_key` looks again
/// itself.
pub fn lists_process(key: &str, process_id: &str) -> bool {
    let state = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade);
    state.is_some_and(|state| {
        state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .samples
            .iter()
            .any(|sample| sample.process_id == process_id)
    })
}

/// Makes the last look at `key` older than what is still shown as current.
#[cfg(any(test, feature = "test-support"))]
pub fn age_samples_for_test(key: &str) {
    let state = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade)
        .expect("the key is watched");
    let mut observation = state.lock().unwrap_or_else(|e| e.into_inner());
    for sample in &mut observation.samples {
        sample.sampled_at_ms = sample.sampled_at_ms.saturating_sub(60_000);
    }
}

pub fn stop_for_key(key: &str, process_id: Option<String>) -> Result<Vec<String>, String> {
    ask(key, |reply| WatchCommand::Stop { process_id, reply })
}

pub fn start_now_for_key(key: &str, process_id: String) -> Result<Vec<String>, String> {
    ask(key, |reply| WatchCommand::StartNow { process_id, reply })
}

fn ask(
    key: &str,
    command: impl FnOnce(mpsc::SyncSender<Result<Vec<String>, String>>) -> WatchCommand,
) -> Result<Vec<String>, String> {
    let state = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade)
        .ok_or_else(|| "the process already ended; refresh Health".to_string())?;
    let sender = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .control
        .clone()
        .ok_or_else(|| "process monitoring ended; refresh Health".to_string())?;
    let (reply, response) = mpsc::sync_channel(1);
    sender
        .send(command(reply))
        .map_err(|_| "process monitoring ended; refresh Health".to_string())?;
    response.recv_timeout(Duration::from_secs(3)).map_err(|_| {
        "the process control did not finish within its deadline; refresh Health".to_string()
    })?
}

pub fn outside_ended_for_key(key: &str) -> bool {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade)
        .is_some_and(|state| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .outside_ended
        })
}

/// An owner that is gone for good, with the start sequence its end follows.
struct OwnerEnd {
    after: u64,
    session_id: Option<String>,
    owner: Option<SessionProcessOwner>,
}

static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LIVE: Mutex<std::collections::BTreeSet<u64>> = Mutex::new(std::collections::BTreeSet::new());
static OWNER_ENDS: Mutex<Vec<OwnerEnd>> = Mutex::new(Vec::new());

pub fn domain_started() -> u64 {
    let started = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    LIVE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(started);
    started
}

pub fn domain_dropped(started: u64) {
    LIVE.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&started);
}

/// Whether the owner of a workload that started at `started` is gone for good.
/// Asked under the registry lock, so no end slips between it and the release.
pub fn owner_ended(
    started: u64,
    session_id: &str,
    owner: &SessionProcessOwner,
    opened_by: Option<&str>,
) -> bool {
    OWNER_ENDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|end| {
            started < end.after
                && end.session_id.as_deref().is_none_or(|id| id == session_id)
                && end
                    .owner
                    .as_ref()
                    .is_none_or(|ended| belongs_to(ended, owner, opened_by))
        })
}

/// Whether work of `owner` (a terminal opened by `opened_by`) is the work of
/// `ended`: an agent's own, and that of the Room terminals it opened.
fn belongs_to(
    ended: &SessionProcessOwner,
    owner: &SessionProcessOwner,
    opened_by: Option<&str>,
) -> bool {
    ended == owner
        || matches!(ended, SessionProcessOwner::Agent(agent_id) if opened_by == Some(agent_id))
}

/// The owner is gone for good (its Room ended or was deleted, the agent was
/// deleted, the kernel stops), unlike a restart: what it left running ends,
/// and so do the jobs of its workloads that are removed only afterwards.
pub fn end_owner(session_id: Option<&str>, owner: Option<&SessionProcessOwner>) {
    {
        let _registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        let oldest = LIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .first()
            .copied();
        let mut ends = OWNER_ENDS.lock().unwrap_or_else(|e| e.into_inner());
        // An end concerns only workloads that started before it.
        ends.retain(|end| oldest.is_some_and(|oldest| oldest < end.after));
        ends.push(OwnerEnd {
            after: SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            session_id: session_id.map(str::to_string),
            owner: owner.cloned(),
        });
    }
    stop_released(session_id, owner);
}

/// The owner of what an ended workload left running stops its work (or is
/// gone, through `end_owner`): those processes end too. An agent's work
/// includes its Room terminals' jobs, even once the terminals are closed.
pub fn stop_released(session_id: Option<&str>, owner: Option<&SessionProcessOwner>) {
    let select = |released: &projection::Listing| {
        session_id.is_none_or(|id| id == released.session_id)
            && owner.is_none_or(|ended| {
                belongs_to(ended, &released.owner, released.opened_by.as_deref())
            })
    };
    // A run whose end its owner left pending ends with its owner too,
    // whether or not its watch is still there.
    end_pending_of(|listing| listing.map_or(session_id.is_none() && owner.is_none(), select));
    let keys = projection::released_keys(select);
    for (_, key) in keys {
        if let Err(error) = stop_for_key(&key, None) {
            crate::logging::error_with_fields(
                "process_resources.released",
                "a released process could not be stopped with its owner",
                serde_json::json!({"error": error}),
            );
        }
    }
}
