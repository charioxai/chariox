//! MP-08 / MP-09 / MP-10 / MP-11 A03: the source interface of the wake
//! service. The ledger owns tasks, obligations, occurrences, receipts and
//! proof of life; a driver owns one `kind` of source (the kernel timer, a
//! terminal, a watcher) and only decides when it occurs. A driver wakes
//! nobody directly: it reports through its `WakeSink`.
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentTaskExecution, AgentWake, Operation, Outcome, WakeEnd,
};
use std::sync::{RwLock, Weak};

/// Result of a stop request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cancel {
    /// Nothing physical was left running; the ledger settles the wake now.
    Done,
    /// The source is stopping; the driver reports the end when it has stopped.
    Pending,
}

/// What a driver knows about a source armed before this kernel started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    Reattached,
    /// Reported as a terminal lost occurrence; the source is never relaunched.
    Lost(String),
    /// The source ended while no kernel watched it: it may have finished its work, and its exit is
    /// unknown. Reported like a loss, but the agent is told to check before running it again.
    EndedUnwatched(String),
    /// Only the kernel's watch was lost: the source may still be running. Reported like a loss,
    /// but the agent is told to look at it, since starting it again would run it twice.
    Unsupervised(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Liveness {
    Live,
    Lost(String),
    /// Only the kernel's watch is gone: the source may still be running.
    Unsupervised(String),
}

/// Drivers are synchronous: one that needs I/O spawns its own task and
/// reports through its sink.
pub trait WakeDriver: Send + Sync {
    fn kind(&self) -> &'static str;
    /// Called after the ledger committed the wake. The driver confirms it with
    /// `WakeSink::verified` (the kernel timer is verified by the scheduler) or
    /// fails the arm, which cancels the wake. `liveness` can be asked as soon as the wake is
    /// confirmed, so a driver counts it among the ones it watches before it confirms it.
    fn arm(&self, wake: &AgentWake) -> Result<(), DaemonError>;
    fn cancel(&self, wake: &AgentWake) -> Result<Cancel, DaemonError>;
    fn recover(&self, wake: &AgentWake) -> Recovery;
    /// After a restart: finishes work the driver still owes for sources that already ended, which
    /// `recover` never sees because it is given only the wakes still active.
    fn reconcile_ended(&self) {}
    /// Read by the 30 s lifecycle sweep for every running wake of this kind.
    fn liveness(&self, wake: &AgentWake) -> Liveness;
}

#[derive(Default)]
pub struct WakeDrivers {
    drivers: RwLock<BTreeMap<&'static str, Weak<dyn WakeDriver>>>,
    /// Drivers that hold no runtime keep themselves alive here; one that does is owned by the
    /// runtime state (see `register_weak`).
    owned: RwLock<Vec<Arc<dyn WakeDriver>>>,
}

impl WakeDrivers {
    pub fn register(&self, driver: Arc<dyn WakeDriver>) {
        self.register_weak(Arc::downgrade(&driver));
        self.owned.write().expect("wake drivers lock").push(driver);
    }
    /// For a driver that holds the runtime: the runtime state keeps it alive, so the registry
    /// inside that state must not (a strong handle here would be a reference cycle).
    pub fn register_weak(&self, driver: Weak<dyn WakeDriver>) {
        let kind = driver.upgrade().expect("registered driver is alive").kind();
        let previous = self
            .drivers
            .write()
            .expect("wake drivers lock")
            .insert(kind, driver);
        assert!(previous.is_none(), "wake driver `{kind}` registered twice");
    }
    pub fn reconcile_ended(&self) {
        let drivers: Vec<_> = self
            .drivers
            .read()
            .expect("wake drivers lock")
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        for driver in drivers {
            driver.reconcile_ended();
        }
    }
    pub fn get(&self, kind: &str) -> Result<Arc<dyn WakeDriver>, DaemonError> {
        self.drivers
            .read()
            .expect("wake drivers lock")
            .get(kind)
            .and_then(Weak::upgrade)
            .ok_or_else(|| {
                crate::durable_state::agent_lifecycle::error(format!(
                    "no wake driver is registered for `{kind}`"
                ))
            })
    }
}

/// The only way a driver wakes anyone.
#[derive(Clone)]
pub struct WakeOccurrence {
    pub wake_id: String,
    /// Unique per wake; a replay of the same id is one admission.
    pub occurrence_id: String,
    /// What happened, e.g. `output_matched`. The ledger reserves its own kinds.
    pub kind: String,
    pub payload: serde_json::Value,
    /// Updated one-line rendering for clients.
    pub summary: Option<String>,
    /// `Some` ends the source and settles its obligation.
    pub end: Option<WakeEnd>,
}

#[derive(Clone)]
pub struct WakeSink {
    state: KernelRuntimeState,
    kind: &'static str,
    /// Occurrences to refuse, as a writer that rejects commits would.
    #[cfg(any(test, feature = "test-support"))]
    reject_next: Arc<std::sync::atomic::AtomicU32>,
}

impl KernelRuntimeState {
    /// The sink for the driver that owns `kind`; it refuses any wake of
    /// another kind before the ledger is touched.
    pub fn wake_sink(&self, kind: &'static str) -> WakeSink {
        WakeSink {
            state: self.clone(),
            kind,
            #[cfg(any(test, feature = "test-support"))]
            reject_next: Arc::default(),
        }
    }
    /// The caller keeps the driver alive: one that reports through a `WakeSink` holds this
    /// state, so a strong handle in the registry would keep the whole kernel alive.
    pub fn register_wake_driver(&self, driver: Weak<dyn WakeDriver>) {
        self.owned.agent_wakes.drivers.register_weak(driver);
    }
}

impl KernelRuntimeOwnedState {
    /// See `KernelRuntimeState::arm_wake_source`; the turn end arms wakes without a runtime state.
    pub fn arm_wake_source(
        &self,
        task: &AgentTaskExecution,
        wake: &AgentWake,
    ) -> Result<(), DaemonError> {
        let store = &self.durable_state_store;
        let driver = self.agent_wakes.drivers.get(&wake.kind)?;
        let mut wake = wake.clone();
        wake.for_a_guest |=
            task.for_a_guest || self.agent_starts_work_for_a_guest(&task.room_id, &task.agent_id);
        store.agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake.clone()),
        })?;
        if let Err(error) = driver.arm(&wake) {
            // The driver started nothing. While the turn runs, its cancel withdraws the wake and
            // the caller reports the refusal; a turn that ended meanwhile hears it from the wake,
            // which ends with it once, so it never stays starting (row 234).
            let cancelled = store.agent_lifecycle(Operation::CancelWake {
                id: wake.id.clone(),
                task: task.task_id.clone(),
                prompt: Some(task.prompt_id.clone()),
                pending: false,
            });
            if cancelled.is_err() {
                store.agent_lifecycle(Operation::WakeOccurred {
                    id: wake.id.clone(),
                    occurrence: format!("{}-start-refused", wake.id),
                    kind: "start_refused".into(),
                    payload: serde_json::json!({
                        "refusal": crate::secret_redaction::redact_secrets(&error.to_string()),
                    }),
                    summary: Some(
                        format!("{} · could not start", wake.label)
                            .chars()
                            .take(120)
                            .collect(),
                    ),
                    end: Some(WakeEnd::Failed),
                    now: crate::session::unix_epoch_ms(),
                })?;
            }
            return Err(error);
        }
        Ok(())
    }
}

impl WakeSink {
    fn own_wake(&self, id: &str) -> Result<AgentWake, DaemonError> {
        let wake = self
            .state
            .owned
            .durable_state_store
            .agent_wake(id)?
            .ok_or_else(|| crate::durable_state::agent_lifecycle::error("wake unavailable"))?;
        if wake.kind != self.kind {
            return Err(crate::durable_state::agent_lifecycle::error(
                "a driver can only report for its own wakes",
            ));
        }
        Ok(wake)
    }

    /// Proof of life for a `starting` wake.
    pub fn verified(&self, wake_id: &str) -> Result<(), DaemonError> {
        let wake = self.own_wake(wake_id)?;
        #[cfg(any(test, feature = "test-support"))]
        verify_hook::run(verify_hook::At::Before, &wake.room_id);
        self.state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::WakeVerified {
                id: wake.id,
                now: crate::session::unix_epoch_ms(),
            })?;
        #[cfg(any(test, feature = "test-support"))]
        verify_hook::run(verify_hook::At::After, &wake.room_id);
        self.state.refresh_wake_projection(&wake.room_id);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reject_next_occurrences(&self, count: u32) {
        self.reject_next
            .store(count, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether the wake still waits for an occurrence this kernel can commit:
    /// it is not settled, and the writer takes writes (a fenced writer needs a
    /// restart, which settles every wake it cannot recover).
    pub fn awaits_occurrence(&self, wake_id: &str) -> bool {
        match self.state.owned.durable_state_store.agent_wake(wake_id) {
            Ok(Some(wake)) => {
                wake.kind == self.kind
                    && matches!(wake.state.as_str(), "starting" | "running")
                    && self
                        .state
                        .owned
                        .durable_state_store
                        .require_writer_healthy()
                        .is_ok()
            }
            Ok(None) => false,
            Err(_) => true,
        }
    }

    pub fn occurred(&self, occurrence: WakeOccurrence) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        #[allow(deprecated)]
        if self
            .reject_next
            // fetch_update: CI pins Rust 1.88, where try_update is unstable.
            .fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |left| left.checked_sub(1),
            )
            .is_ok()
        {
            return Err(crate::durable_state::agent_lifecycle::error(
                "durable writer rejected the occurrence",
            ));
        }
        let wake = self.own_wake(&occurrence.wake_id)?;
        let Outcome::Wakes(changed) = self
            .state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::WakeOccurred {
                id: wake.id.clone(),
                occurrence: occurrence.occurrence_id,
                kind: occurrence.kind,
                payload: occurrence.payload,
                summary: occurrence.summary,
                end: occurrence.end,
                now: crate::session::unix_epoch_ms(),
            })
            .inspect_err(|_| self.state.deliver_committed_wake(&wake))?
        else {
            return Err(crate::durable_state::agent_lifecycle::error(
                "wake occurrence outcome mismatch",
            ));
        };
        // A replay or an occurrence after the end changes nothing.
        if let Some(changed) = changed.first() {
            self.state.record_owner_cancelled_wait_if_closed(changed);
            self.state.wake_notice(
                changed,
                format!("Wake '{}': {}", changed.label, changed.summary),
            );
            self.state.schedule_wake_delivery(changed);
        }
        Ok(())
    }
}

/// The kernel clock. Its wakes are verified, fired and cancelled inside the
/// ledger by the scheduler, so the driver has nothing physical to run.
pub struct TimerDriver;

impl WakeDriver for TimerDriver {
    fn kind(&self) -> &'static str {
        "timer"
    }
    fn arm(&self, _wake: &AgentWake) -> Result<(), DaemonError> {
        Ok(())
    }
    fn cancel(&self, _wake: &AgentWake) -> Result<Cancel, DaemonError> {
        Ok(Cancel::Done)
    }
    fn recover(&self, _wake: &AgentWake) -> Recovery {
        Recovery::Reattached
    }
    fn liveness(&self, _wake: &AgentWake) -> Liveness {
        Liveness::Live
    }
}

impl KernelRuntimeState {
    /// Arms a new wake for the running turn of `task`: the ledger commits it
    /// (obligation, registration, wake), then its driver starts the source. A
    /// driver that cannot start it leaves no armed wake behind.
    pub fn arm_wake_source(
        &self,
        task: &AgentTaskExecution,
        wake: &AgentWake,
    ) -> Result<(), DaemonError> {
        self.owned.arm_wake_source(task, wake)
    }

    /// Cancels one wake. The ledger records the intent first (a driver-held
    /// source becomes `cancelling`), then the driver stops it; the wake is
    /// settled once the driver has physically stopped.
    pub fn cancel_wake_source(
        &self,
        wake: &AgentWake,
        task: &str,
        prompt: Option<&str>,
    ) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        let driver_held = matches!(wake.state.as_str(), "starting" | "running" | "cancelling");
        let cancel = |pending| Operation::CancelWake {
            id: wake.id.clone(),
            task: task.into(),
            prompt: prompt.map(str::to_owned),
            pending,
        };
        store.agent_lifecycle(cancel(driver_held))?;
        if driver_held
            && self
                .owned
                .agent_wakes
                .drivers
                .get(&wake.kind)?
                .cancel(wake)?
                == Cancel::Done
        {
            store.agent_lifecycle(cancel(false))?;
        }
        self.close_cards_following(wake);
        Ok(())
    }
}

/// Lets a test act between a wake's arming and its driver's confirmation, keyed by Room.
#[cfg(any(test, feature = "test-support"))]
pub mod verify_hook {
    /// Around the durable write that makes a starting wake run.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum At {
        Before,
        After,
    }

    type Hook = Box<dyn FnOnce() + Send>;
    static HOOKS: std::sync::Mutex<Vec<(At, String, Hook)>> = std::sync::Mutex::new(Vec::new());

    pub fn set(at: At, room: &str, hook: impl FnOnce() + Send + 'static) {
        HOOKS
            .lock()
            .unwrap()
            .push((at, room.to_owned(), Box::new(hook)));
    }

    pub fn run(at: At, room: &str) {
        let hook = {
            let mut hooks = HOOKS.lock().unwrap();
            hooks
                .iter()
                .position(|(when, owner, _)| *when == at && owner == room)
                .map(|index| hooks.remove(index).2)
        };
        if let Some(hook) = hook {
            hook();
        }
    }
}
