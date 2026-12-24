//! MP-08 / MP-09 / MP-10 / MP-11 A03: kernel-owned wake scheduler.
//! The 1 s scheduler fires durable wakes; the 30 s lifecycle sweep is its
//! dead-man switch and each watches the other's heartbeat. Neither can stall
//! silently: every miss raises a notice on all clients and is retried.
use super::wake_driver::{Liveness, Recovery};
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, Operation, Outcome, WakeEnd, SWEEP_MS};
use std::sync::atomic::AtomicBool;

const WAKE_TICK_MS: u64 = 1_000;
/// Maximum sleep between scheduler passes when no timers, deadlines, active turns,
/// pending interactions, or usage-limit stops are armed (30× fewer idle wakeups).
const IDLE_WAKE_TICK_MS: u64 = 30_000;
/// Heartbeat cap while timers are armed, staying strictly below `WAKE_FIRE_TOLERANCE_MS`
/// so the lifecycle sweep's dead-man switch never false-alerts on long timers.
const ARMED_WAKE_HEARTBEAT_CAP_MS: u64 = 10_000;
/// Periodic crash-recovery orphan sweep cadence (also runs immediately on boot).
const ORPHAN_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// Minimum interval between `BeatDeadlineClock` durable fsyncs while a deadline is armed.
const DEADLINE_CLOCK_BEAT_INTERVAL_MS: u64 = 10_000;
/// A due timer fires within this bound or the sweep alerts and fires it.
pub(crate) const WAKE_FIRE_TOLERANCE_MS: u64 = 15_000;
/// A fired wake reaches its turn within this bound or the sweep alerts.
pub(crate) const WAKE_DELIVERY_TOLERANCE_MS: u64 = 60_000;
const VERIFY_WAIT_MS: u64 = 5_000;
/// Drill-only stall fault: while this file exists the scheduler skips ticks.
const STALL_FAULT_ENV: &str = "CHARIOX_WAKE_SCHEDULER_STALL_FILE";
/// Drill-only task fault: while this file lists an agent id (one per line), the lifecycle sweep's
/// settlement of that agent's tasks does not end.
const TASK_STALL_FAULT_ENV: &str = "CHARIOX_SWEEP_TASK_STALL_FILE";

/// First re-ask of a task the sweep waited for and that did not settle, doubling per further miss
/// up to `ASK_BACKOFF_MAX_MS`. A task that cannot settle is warned once per miss, not once per
/// pass: the restored backlog of a whole fleet (20A7 11-27: 2466 tasks of 612 agents, 43887
/// "did not settle" warns in 50 min) must not flood the pass that asks it.
const ASK_BACKOFF_MS: u64 = 5 * 60_000;
const ASK_BACKOFF_MAX_MS: u64 = 60 * 60_000;
/// How long the wake dead-man check may run before the pass reports it degraded. The check
/// probes sources that may not answer; the pass never waits on it. Tests hold a probe to
/// prove the degradation is reported while it is still held.
#[cfg(test)]
const WAKE_CHECK_LIMIT: Duration = Duration::from_secs(2);
#[cfg(not(test))]
const WAKE_CHECK_LIMIT: Duration = Duration::from_secs(180);

/// What a report of a lost watch tells its agent to do: the kernel never starts the work again, the agent does.
const LOST_NEXT_STEP: &str = "what it watched is gone: start it again and watch the new one";
/// What a report of work that ended while no kernel watched it tells its agent: it may have done
/// its job, and running it again repeats its effects.
const ENDED_UNWATCHED_NEXT_STEP: &str =
    "it may have finished its work: check its output and what it changed before running it again";
/// What a report of a watch whose source may still be running tells its agent: a second start
/// would run the work twice.
const UNSUPERVISED_NEXT_STEP: &str = "it may still be running: look at it before starting it again";

pub(crate) struct AgentWakeMonitor {
    pub(super) started_at_ms: u64,
    scheduler_tick_ms: AtomicU64,
    sweep_ms: AtomicU64,
    #[cfg(test)]
    last_deadline_clock_beat_ms: AtomicU64,
    scheduler_stall_alerted: AtomicBool,
    sweep_stall_alerted: AtomicBool,
    tick_failure_alerted: AtomicBool,
    /// The wake dead-man check is degraded: reported once when it starts, again when it recovers,
    /// never per pass.
    deadman_degraded: AtomicBool,
    /// Timer rescue and receipt checks have their own admission, independent
    /// of source probes and deadline upkeep.
    deadman_outstanding: AtomicBool,
    /// A source-liveness probe is outstanding: a new one starts only when this one's own
    /// body has ended. The probes park their own threads and run apart from the dead-man
    /// check's deadline retries, due-timer rescue and receipt alerts.
    probe_outstanding: AtomicBool,
    /// The source probes are degraded: reported once when it starts, again when they
    /// recover, never per pass.
    probe_degraded: AtomicBool,
    /// Set once `recover_driver_wakes` has run on this boot; before then, the
    /// liveness sweep must not preempt restart recovery for pre-boot wakes.
    drivers_recovered: AtomicBool,
    stall_fault: Option<PathBuf>,
    task_stall_fault: std::sync::Mutex<Option<PathBuf>>,
    /// Per task the sweep asked and waited for: when it may be asked again, and how many times in
    /// a row it has not settled. Tasks absent from it are asked by the next pass that finds them.
    task_asks: std::sync::Mutex<BTreeMap<String, TaskAsk>>,
    /// What the scheduler loop and the lifecycle sweep wait on, named in their stall reports.
    pub(super) scheduler_step: super::supervision_step::SupervisionStep,
    pub(super) sweep_step: super::supervision_step::SupervisionStep,
    pub(super) leased_polls: std::sync::Mutex<BTreeSet<String>>,
    pub(super) processes: super::agent_process_watch::WatchedProcesses,
    /// Sources of every other kind; watched processes stay with `processes`.
    pub(super) drivers: super::wake_driver::WakeDrivers,
}

impl AgentWakeMonitor {
    #[cfg(test)]
    pub(super) fn deadman_status_for_test(&self) -> (bool, bool) {
        (
            self.deadman_outstanding.load(Ordering::Acquire),
            self.deadman_degraded.load(Ordering::Acquire),
        )
    }

    pub(super) fn new() -> Self {
        let monitor = Self {
            started_at_ms: crate::session::unix_epoch_ms(),
            scheduler_tick_ms: AtomicU64::new(0),
            sweep_ms: AtomicU64::new(0),
            #[cfg(test)]
            last_deadline_clock_beat_ms: AtomicU64::new(0),
            scheduler_stall_alerted: AtomicBool::new(false),
            sweep_stall_alerted: AtomicBool::new(false),
            tick_failure_alerted: AtomicBool::new(false),
            deadman_degraded: AtomicBool::new(false),
            deadman_outstanding: AtomicBool::new(false),
            probe_outstanding: AtomicBool::new(false),
            probe_degraded: AtomicBool::new(false),
            drivers_recovered: AtomicBool::new(false),
            stall_fault: std::env::var_os(STALL_FAULT_ENV).map(PathBuf::from),
            task_stall_fault: std::sync::Mutex::new(
                std::env::var_os(TASK_STALL_FAULT_ENV).map(PathBuf::from),
            ),
            task_asks: std::sync::Mutex::new(BTreeMap::new()),
            processes: Default::default(),
            scheduler_step: Default::default(),
            sweep_step: Default::default(),
            leased_polls: Default::default(),
            drivers: Default::default(),
        };
        monitor
            .drivers
            .register(Arc::new(super::wake_driver::TimerDriver));
        monitor
    }

    /// Returns whether `tick_agent_deadlines` should commit a `BeatDeadlineClock`
    /// heartbeat at `now`. Resets when no deadlines are armed so the first tick
    /// after arming beats immediately, then paces beats to `DEADLINE_CLOCK_BEAT_INTERVAL_MS`
    /// instead of fsyncing SQLite every second.
    #[cfg(test)]
    pub(super) fn deadline_clock_beat_due(&self, now: u64, has_armed_deadlines: bool) -> bool {
        if !has_armed_deadlines {
            self.last_deadline_clock_beat_ms.store(0, Ordering::Release);
            return false;
        }
        let last = self.last_deadline_clock_beat_ms.load(Ordering::Acquire);
        last == 0 || now < last || now.saturating_sub(last) >= DEADLINE_CLOCK_BEAT_INTERVAL_MS
    }

    #[cfg(test)]
    pub(super) fn record_deadline_clock_beat(&self, now: u64) {
        self.last_deadline_clock_beat_ms
            .store(now, Ordering::Release);
    }

    /// How long the scheduler has been silent: since its last tick, or since the kernel started
    /// when it has not ticked yet.
    fn scheduler_silent_ms(&self, now: u64) -> u64 {
        let tick = self.scheduler_tick_ms.load(Ordering::Acquire);
        now.saturating_sub(tick.max(self.started_at_ms))
    }

    #[cfg(test)]
    pub(super) fn set_task_stall_fault(&self, file: PathBuf) {
        *self
            .task_stall_fault
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(file);
    }

    /// Drill fault: a settlement of `agent`'s task that does not end while the fault file names it.
    pub(super) async fn hold_while_task_stall_fault_names(&self, agent: &str) {
        loop {
            let file = self
                .task_stall_fault
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let named = file
                .and_then(|file| std::fs::read_to_string(file).ok())
                .is_some_and(|names| names.lines().any(|name| name.trim() == agent));
            if !named {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Why the lifecycle sweep has not passed its dead-man check since `since`.
    fn sweep_stall_report(&self, since: u64) -> String {
        let held = match self.sweep_step.current() {
            Some((step, entered)) => format!("its pass waits on {step} since {}", iso(entered)),
            None => "no pass has started since".into(),
        };
        format!("Kernel supervision sweep stalled since {}: {held}; wake delivery checks are degraded; timers still fire", iso(since))
    }

    /// True while the task's ask backoff holds: the pass skips it without a claim, a spawn or a
    /// warn.
    pub(super) fn task_ask_held(&self, task: &str, now: u64) -> bool {
        self.task_asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(task)
            .is_some_and(|ask| ask.next_ask_ms > now)
    }

    /// Records a task the sweep waited for and that did not settle: warned once for this miss,
    /// not asked again until a doubling backoff expires.
    pub(super) fn task_did_not_settle(&self, task: &str, now: u64) -> u64 {
        let mut asks = self.task_asks.lock().unwrap_or_else(|e| e.into_inner());
        let ask = asks.entry(task.to_owned()).or_default();
        ask.misses = ask.misses.saturating_add(1);
        let backoff = ASK_BACKOFF_MS
            .saturating_mul(1_u64 << ask.misses.saturating_sub(1).min(4))
            .min(ASK_BACKOFF_MAX_MS);
        ask.next_ask_ms = now.saturating_add(backoff);
        backoff
    }

    /// A task the sweep settled: the next pass that finds it undone asks it again at once.
    pub(super) fn task_settled(&self, task: &str) {
        self.task_asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task);
    }
}

/// One task the sweep asked and waited for: when it may be asked again, and how many times in a
/// row it has not settled.
#[derive(Default)]
struct TaskAsk {
    next_ask_ms: u64,
    misses: u32,
}

fn armed(w: &AgentWake) -> bool {
    matches!(
        w.state.as_str(),
        "scheduled" | "starting" | "running" | "cancelling"
    )
}

pub(super) fn iso(ms: u64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64)
        .map(|t| t.format("%H:%M:%SZ").to_string())
        .unwrap_or_else(|| ms.to_string())
}

impl KernelRuntimeState {
    pub(crate) async fn run_agent_wake_scheduler(&self) {
        // JoinSet aborts the separate maintenance task when this scheduler is
        // cancelled at kernel shutdown, including a pending Vault interaction.
        let mut maintenance = tokio::task::JoinSet::new();
        // An orphan's cleanup can wait on a worker or on the process registry;
        // due wakes must not wait with it. One pass at a time.
        let mut orphan_sweep = tokio::task::JoinSet::new();
        let mut last_orphan_sweep: Option<Instant> = None;
        // The owner of a waiting command is looked up in the process registry too.
        let mut process_waits = tokio::task::JoinSet::new();
        let mut recovered = false;
        let mut worker_recovered = false;
        loop {
            let step = &self.owned.agent_wakes.scheduler_step;
            if maintenance.is_empty() {
                let state = self.clone();
                maintenance.spawn(async move { state.run_disk_maintenance().await });
            }
            step.enter("deadline cleanup");
            if let Err(error) = self
                .tick_agent_deadlines(crate::session::unix_epoch_ms())
                .await
            {
                tracing::warn!(%error, "MP-08/MP-09/MP-10/MP-11: deadline cleanup retained for retry");
            }
            step.enter("usage limit resumes");
            if let Err(error) = self
                .tick_usage_limit_stops(crate::session::unix_epoch_ms())
                .await
            {
                tracing::warn!(%error, "usage limit resume retained for retry");
            }
            step.enter("usage resets");
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                self.tick_provider_usage_resets(crate::session::unix_epoch_ms()),
            )
            .await;
            while orphan_sweep.try_join_next().is_some() {}
            if orphan_sweep.is_empty()
                && last_orphan_sweep.is_none_or(|at| at.elapsed() >= ORPHAN_SWEEP_INTERVAL)
            {
                last_orphan_sweep = Some(Instant::now());
                let state = self.clone();
                orphan_sweep.spawn(async move { state.end_orphaned_sub_agents().await });
            }
            step.enter("agent tree publication");
            self.publish_changed_agent_trees();
            step.enter("watched process recovery");
            if !worker_recovered {
                worker_recovered = self
                    .recover_worker_processes(
                        crate::hot_reload::take_watched(),
                        crate::session::unix_epoch_ms(),
                    )
                    .is_ok();
            }
            step.enter("watched process waits");
            while process_waits.try_join_next().is_some() {}
            if process_waits.is_empty() {
                let state = self.clone();
                process_waits.spawn_blocking(move || state.deliver_process_waits());
            }
            step.enter("the wake tick");
            let monitor = &self.owned.agent_wakes;
            let paused = monitor.stall_fault.as_ref().is_some_and(|p| p.exists());
            if !paused
                && self.owned.config_projection.snapshot().room_agent_tools
                && self.owned.publication_activation.is_active()
            {
                let now = crate::session::unix_epoch_ms();
                monitor.scheduler_tick_ms.store(now, Ordering::Release);
                if monitor
                    .scheduler_stall_alerted
                    .swap(false, Ordering::AcqRel)
                {
                    self.notify_wake_owners(None, |_| {
                        "Wake scheduler recovered; due wakes fire on time again".into()
                    });
                }
                if !recovered {
                    recovered = self
                        .recover_lost_agent_processes(now)
                        .and_then(|()| self.recover_driver_wakes(now))
                        .is_ok();
                }
                match self.tick_agent_wakes(now, true).await {
                    Err(error) => {
                        tracing::warn!(%error, "MP-08/MP-09/MP-10/MP-11 A03: wake tick retained for the dead-man sweep");
                        if !monitor.tick_failure_alerted.swap(true, Ordering::AcqRel) {
                            self.notify_wake_owners(None, |_| "Wake alert: durable wake supervision failed; timers and receipts are not assumed successful. Retrying; restore durable state if this persists".into());
                        }
                    }
                    Ok(()) => {
                        if monitor.tick_failure_alerted.swap(false, Ordering::AcqRel) {
                            self.notify_wake_owners(None, |_| {
                                "Durable wake supervision recovered".into()
                            });
                        }
                    }
                }
                let sweep = monitor.sweep_ms.load(Ordering::Acquire);
                if sweep != 0
                    && now.saturating_sub(sweep) > 3 * SWEEP_MS
                    && !monitor.sweep_stall_alerted.swap(true, Ordering::AcqRel)
                {
                    let report = monitor.sweep_stall_report(sweep);
                    tracing::warn!(%report, "MP-08/MP-09/MP-10/MP-11 A03: lifecycle sweep stalled");
                    self.notify_wake_owners(None, |_| report.clone());
                }
            }
            let wake_notified = self.owned.durable_state_store.wake_scheduler_notified();
            tokio::pin!(wake_notified);
            wake_notified.as_mut().enable();
            let sleep_for = self.next_wake_scheduler_sleep(crate::session::unix_epoch_ms(), paused);
            step.leave();
            tokio::select! {
                _ = &mut wake_notified => {},
                _ = tokio::time::sleep(sleep_for) => {},
                result = maintenance.join_next() => {
                    tracing::warn!(?result, "disk maintenance stopped; restarting on the next tick");
                    tokio::time::sleep(Duration::from_millis(WAKE_TICK_MS)).await;
                }
            }
        }
    }

    fn has_timed_or_watched_pending_interaction(&self) -> bool {
        let pending = self.owned.pending_interactions.write();
        if pending.is_empty() {
            return false;
        }
        let mut rooms_to_check = BTreeSet::new();
        for interaction in pending.values() {
            if interaction.async_task_id.is_some()
                || interaction.kernel_operation_deadline.is_some()
            {
                return true;
            }
            if interaction.belongs_to(&self.owned.session_store) {
                rooms_to_check.insert(interaction.session_id.clone());
            }
        }
        drop(pending);
        rooms_to_check.into_iter().any(|room| {
            self.owned
                .session_store
                .get_session(&room)
                .is_ok_and(|session| {
                    session
                        .active_interactions()
                        .iter()
                        .any(|card| card.view().is_some())
                })
        })
    }

    fn next_wake_scheduler_sleep(&self, now: u64, paused: bool) -> Duration {
        if paused
            || !self.active_turn_snapshot().is_empty()
            || self.has_timed_or_watched_pending_interaction()
        {
            return Duration::from_millis(WAKE_TICK_MS);
        }
        let mut wait_ms = IDLE_WAKE_TICK_MS;
        let store = &self.owned.durable_state_store;
        if let Ok(timers) = store.agent_armed_timers() {
            if !timers.is_empty() {
                wait_ms = wait_ms.min(ARMED_WAKE_HEARTBEAT_CAP_MS);
                for timer in timers {
                    if timer.verified_at_ms.is_none() {
                        wait_ms = wait_ms.min(50);
                    } else if let Some(due) = timer.next_due_ms {
                        if due > now {
                            wait_ms = wait_ms.min((due - now).max(50));
                        } else {
                            // Still scheduled and due after the tick pass (e.g., backpressured): retry at 1 s.
                            wait_ms = wait_ms.min(WAKE_TICK_MS);
                        }
                    }
                }
            }
        }
        if let Ok(deadlines) = store.agent_deadlines() {
            for deadline in deadlines {
                if deadline.state == crate::local::AgentDeadlineState::Armed {
                    wait_ms = wait_ms.min(DEADLINE_CLOCK_BEAT_INTERVAL_MS);
                    if deadline.deadline_ms > now {
                        wait_ms = wait_ms.min((deadline.deadline_ms - now).max(50));
                    } else {
                        // Still armed and due after the tick pass: retry at the normal 1 s cadence.
                        wait_ms = wait_ms.min(WAKE_TICK_MS);
                    }
                    continue;
                }
                // Completed Reached rows remain persisted in SQLite; exclude them from pacing
                // while keeping the 1 s retry cadence for unfinished cleanup.
                let cleanup_pending = deadline.stopped_at_ms.is_none()
                    || self
                        .agent_work_remains(&deadline.session_id, &deadline.agent_id)
                        .unwrap_or(true);
                if cleanup_pending {
                    wait_ms = wait_ms.min(WAKE_TICK_MS);
                }
            }
        }
        for agent in self.owned.agent_store.list_agents() {
            let Some(stop) = agent.usage_limit_stop() else {
                continue;
            };
            wait_ms = wait_ms.min(ARMED_WAKE_HEARTBEAT_CAP_MS);
            if let crate::agent::UsageLimitStopState::Armed { at_ms } = stop.state {
                if at_ms > now {
                    wait_ms = wait_ms.min((at_ms - now).max(50));
                } else {
                    wait_ms = wait_ms.min(WAKE_TICK_MS);
                }
            }
        }
        Duration::from_millis(wait_ms)
    }

    /// Fires due wakes and (from the scheduler only) arms new ones.
    async fn tick_agent_wakes(&self, now: u64, verify: bool) -> Result<(), DaemonError> {
        // Timers read only their scheduled rows. A failed reconciliation or an unreadable
        // historical wake must not hold back the kernel clock.
        self.tick_timer_wakes(now, verify)?;
        self.tick_interaction_wakes(now)?;
        self.resume_browser_region_cards();
        let store = &self.owned.durable_state_store;
        for wake in store.live_leased_agent_wakes()? {
            self.ensure_leased_process_poll(&wake);
        }
        Ok(())
    }

    fn tick_timer_wakes(&self, now: u64, verify: bool) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        let timers = store.agent_armed_timers()?;
        if verify && timers.iter().any(|w| w.verified_at_ms.is_none()) {
            store.agent_lifecycle(Operation::VerifyWakes { now })?;
        }
        let due: Vec<_> = timers
            .into_iter()
            .filter(|w| w.next_due_ms.is_some_and(|d| d <= now))
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        let Outcome::Wakes(fired) = store
            .agent_lifecycle(Operation::FireWakes { now })
            .inspect_err(|_| {
                for wake in &due {
                    self.deliver_committed_wake(wake);
                }
            })?
        else {
            return Err(crate::durable_state::agent_lifecycle::error(
                "wake fire outcome mismatch",
            ));
        };
        let mut recipients = BTreeSet::new();
        for wake in fired {
            if wake.last_delivery.as_deref() == Some("backpressured") {
                self.wake_notice(&wake, format!("Wake alert: '{}' is backpressured by its recipient; its due occurrence is retained and other timers continue", wake.label));
                recipients.insert((wake.room_id, wake.agent_id));
                continue;
            }
            if wake.state == "cancelled" {
                self.wake_notice(&wake, format!("Wake alert: '{}' was due and ended without firing: the agent waits until its owner resumes or cancels it", wake.label));
                recipients.insert((wake.room_id, wake.agent_id));
                continue;
            }
            let due = due
                .iter()
                .find(|d| d.id == wake.id)
                .and_then(|d| d.next_due_ms)
                .unwrap_or(now);
            let late = now.saturating_sub(due);
            let text = if late > WAKE_FIRE_TOLERANCE_MS {
                format!("Wake alert: '{}' was due at {} and fired {} s late (kernel down, host asleep or scheduler stalled); delivering now", wake.label, iso(due), late / 1000)
            } else {
                format!("Wake '{}' fired (due {})", wake.label, iso(due))
            };
            self.wake_notice(&wake, text);
            self.close_cards_following(&wake);
            recipients.insert((wake.room_id, wake.agent_id));
        }
        for (room, agent) in recipients {
            let state = self.clone();
            tokio::spawn(async move {
                if let Err(error) = Box::pin(state.deliver_agent_inbox(&room, &agent)).await {
                    tracing::warn!(%error, "MP-08/MP-09/MP-10/MP-11 A03: wake delivery retained for the sweep");
                }
                state.refresh_wake_projection(&room);
            });
        }
        Ok(())
    }

    /// Dead-man switch run by the 30 s lifecycle sweep.
    pub(super) async fn sweep_agent_wakes(&self, now: u64) -> Result<(), DaemonError> {
        let monitor = &self.owned.agent_wakes;
        monitor.sweep_ms.store(now, Ordering::Release);
        monitor.sweep_stall_alerted.store(false, Ordering::Release);
        let store = &self.owned.durable_state_store;
        let tick = monitor.scheduler_tick_ms.load(Ordering::Acquire);
        let timers = store.agent_armed_timers()?;
        if !timers.is_empty()
            && monitor.scheduler_silent_ms(now) > WAKE_FIRE_TOLERANCE_MS
            && !monitor.scheduler_stall_alerted.swap(true, Ordering::AcqRel)
        {
            let since = if tick == 0 {
                "kernel start".into()
            } else {
                iso(tick)
            };
            let held = match monitor.scheduler_step.current() {
                Some((step, entered)) => format!("; it waits on {step} since {}", iso(entered)),
                None => String::new(),
            };
            let report = format!("Wake alert: scheduler stalled (no tick since {since}{held}); the kernel sweep fires due wakes until it recovers");
            tracing::warn!(%report, "MP-08/MP-09/MP-10/MP-11 A03: wake scheduler stalled");
            self.notify_wake_owners(Some(&timers), |_| report.clone());
        }
        if timers.iter().any(|w| {
            w.next_due_ms
                .is_some_and(|d| d + WAKE_FIRE_TOLERANCE_MS < now)
        }) {
            self.tick_timer_wakes(now, false)?;
        }
        let wakes: BTreeMap<_, _> = store
            .agent_wakes(None, None)?
            .into_iter()
            .map(|w| (w.id.clone(), w))
            .collect();
        for receipt in store.agent_wake_receipts(None, None)? {
            let Some(wake) = wakes.get(&receipt.wake_id) else {
                continue;
            };
            if receipt.delivered_at_ms.is_none()
                && receipt
                    .fired_at_ms
                    .saturating_add(WAKE_DELIVERY_TOLERANCE_MS)
                    < now
                && !receipt.alerted
                && receipt.delivery != "expired"
            {
                store.agent_lifecycle(Operation::WakeAlerted {
                    id: wake.id.clone(),
                    sequence: receipt.sequence,
                })?;
                let outcome = if receipt.delivery == "failed" {
                    "the agent did not start and the wake will not be retried"
                } else {
                    "retrying"
                };
                self.wake_notice(wake, format!("Wake alert: '{}' fire {} at {} is not delivered after {} s (delivery {}); {outcome}", wake.label, receipt.sequence, iso(receipt.fired_at_ms), (now - receipt.fired_at_ms) / 1000, receipt.delivery));
            }
        }
        Ok(())
    }

    /// The pass's own dead-man heartbeat, and the check apart from it. The heartbeat says the
    /// sweep passed; the check (deadline cleanup, due-timer rescue, receipt alerts, source
    /// probes) runs in its own work, so a source that does not answer — or a store that does
    /// not — degrades wake delivery checks without ever holding the pass (20A7 11-27: the pass
    /// waited on this check from 12:32:57Z). A degraded check is reported once, on the
    /// transition, and again when it recovers; never per pass.
    pub(super) fn spawn_wake_deadman_check(&self, now: u64) {
        let monitor = &self.owned.agent_wakes;
        monitor.sweep_ms.store(now, Ordering::Release);
        monitor.sweep_stall_alerted.store(false, Ordering::Release);
        // Durable store operations can block inside a single future poll.
        // Supervise that physical worker independently and retain admission
        // until it exits, even after reporting its existing deadline.
        if !monitor.deadman_outstanding.swap(true, Ordering::AcqRel) {
            let state = self.clone();
            tokio::spawn(async move {
                let monitor = &state.owned.agent_wakes;
                let checking = state.clone();
                let runtime = tokio::runtime::Handle::current();
                let mut worker = tokio::task::spawn_blocking(move || {
                    runtime.block_on(checking.sweep_agent_wakes(now))
                });
                let result = match tokio::time::timeout(WAKE_CHECK_LIMIT, &mut worker).await {
                    Ok(result) => result,
                    Err(_) => {
                        if !monitor.deadman_degraded.swap(true, Ordering::AcqRel) {
                            crate::logging::warn_with_fields(
                                "runtime.agent_lifecycle",
                                "MP-08/MP-09/MP-10/MP-11 A03: the wake dead-man check stalled; its physical worker retains admission until it exits",
                                serde_json::json!({"held_check": true}),
                            );
                        }
                        worker.await
                    }
                };
                monitor.deadman_outstanding.store(false, Ordering::Release);
                let result = result
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "supervise wake dead-man check",
                        message: error.to_string(),
                    })
                    .and_then(|result| result);
                match result {
                    Ok(()) => {
                        if monitor.deadman_degraded.swap(false, Ordering::AcqRel) {
                            crate::logging::warn_with_fields(
                                "runtime.agent_lifecycle",
                                "MP-08/MP-09/MP-10/MP-11 A03: the wake dead-man check recovered; wake delivery checks run again",
                                serde_json::json!({"held_check": true}),
                            );
                        }
                    }
                    Err(error) => {
                        if !monitor.deadman_degraded.swap(true, Ordering::AcqRel) {
                            crate::logging::warn_with_fields(
                                "runtime.agent_lifecycle",
                                "MP-08/MP-09/MP-10/MP-11 A03: the wake dead-man check is degraded; it runs apart from the sweep and is retried until it recovers",
                                serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
                            );
                        }
                    }
                }
            });
        }
        // Deadline upkeep has its own existing task-work admission and time
        // limit. Waiting for its edit lock must not hold timer rescue or receipts.
        self.spawn_task_work("wake-deadline-upkeep".into(), move |state| async move {
            state.sweep_wake_deadlines(now).await
        });
        self.spawn_wake_driver_probes(now);
    }

    async fn sweep_wake_deadlines(&self, now: u64) -> Result<(), DaemonError> {
        // A deadline whose sources are still stopping retries on its own; it
        // must not hold back supervision of every other wake.
        if let Err(error) = self.tick_agent_deadlines(now).await {
            tracing::warn!(%error, "MP-08/MP-09/MP-10/MP-11: deadline cleanup retained for retry");
        }
        // Every worker is asked at once with its own 5 s bound; this bound only keeps a stuck
        // relay from holding the sweep. An unanswered worker's entry stays for the next one.
        match tokio::time::timeout(Duration::from_secs(10), self.rearm_leased_agent_deadlines()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "a worker still holds a leased agent's deadline from before the pause; retrying at the next sweep"),
            Err(_) => tracing::warn!("telling the workers the shifted deadlines took too long; retrying at the next sweep"),
        }
        Ok(())
    }

    /// The source liveness probes, apart from the check: a probe may park its thread and
    /// never return (20A7 11-27), so their own admission holds one probe worker at a time and
    /// is cleared by the probe's own body — one degraded source costs one parked thread, and
    /// the deadline retries, due-timer rescue and receipt alerts of the check keep running
    /// regardless of it.
    fn spawn_wake_driver_probes(&self, now: u64) {
        let monitor = &self.owned.agent_wakes;
        if monitor.probe_outstanding.swap(true, Ordering::AcqRel) {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let monitor = &state.owned.agent_wakes;
            let probing = state.clone();
            let probed = tokio::task::spawn_blocking(move || {
                let probed = probing.sweep_driver_liveness(now);
                probing
                    .owned
                    .agent_wakes
                    .probe_outstanding
                    .store(false, Ordering::Release);
                probed
            });
            match tokio::time::timeout(WAKE_CHECK_LIMIT, probed).await {
                Ok(Ok(Ok(()))) => {
                    if monitor.probe_degraded.swap(false, Ordering::AcqRel) {
                        crate::logging::warn_with_fields(
                            "runtime.agent_lifecycle",
                            "MP-08/MP-09/MP-10/MP-11 A03: the wake source probes recovered",
                            serde_json::json!({"held_check": true}),
                        );
                    }
                }
                // A probe that failed, or one whose blocking body never answered cleanly,
                // still cleared its own outstanding mark on its way out.
                Ok(Ok(Err(error))) => {
                    if !monitor.probe_degraded.swap(true, Ordering::AcqRel) {
                        crate::logging::warn_with_fields(
                            "runtime.agent_lifecycle",
                            "MP-08/MP-09/MP-10/MP-11 A03: the wake source probes are degraded; they run apart from the sweep and are retried until they recover",
                            serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
                        );
                    }
                }
                Ok(Err(error)) => {
                    if !monitor.probe_degraded.swap(true, Ordering::AcqRel) {
                        crate::logging::warn_with_fields(
                            "runtime.agent_lifecycle",
                            "MP-08/MP-09/MP-10/MP-11 A03: the wake source probes are degraded; they run apart from the sweep and are retried until they recover",
                            serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
                        );
                    }
                }
                Err(_) => {
                    // The probe's own body clears the outstanding mark when it ends, and a
                    // fresh probe then starts. Only this report leaves the timeout itself.
                    if !monitor.probe_degraded.swap(true, Ordering::AcqRel) {
                        crate::logging::warn_with_fields(
                            "runtime.agent_lifecycle",
                            "MP-08/MP-09/MP-10/MP-11 A03: the wake source probes are held by a source that does not answer; due-timer rescue and receipt alerts continue; a fresh probe starts when this one ends",
                            serde_json::json!({"held_check": true}),
                        );
                    }
                }
            }
        });
    }

    /// Proof of life: wait for the scheduler's arm receipt of a new timer.
    pub(super) async fn await_wake_verification(&self, id: &str) -> Option<u64> {
        let deadline = Instant::now() + Duration::from_millis(VERIFY_WAIT_MS);
        while Instant::now() < deadline {
            let verified = self
                .owned
                .durable_state_store
                .agent_wake_verification(id)
                .ok()?;
            if verified.is_some() {
                return verified;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    }

    pub(super) fn wake_scheduler_health(&self, now: u64) -> serde_json::Value {
        let monitor = &self.owned.agent_wakes;
        let tick = monitor.scheduler_tick_ms.load(Ordering::Acquire);
        serde_json::json!({"last_tick_at_ms":tick,"stalled":monitor.scheduler_silent_ms(now) > WAKE_FIRE_TOLERANCE_MS,"fire_tolerance_ms":WAKE_FIRE_TOLERANCE_MS,"delivery_tolerance_ms":WAKE_DELIVERY_TOLERANCE_MS})
    }

    /// After a restart no process from an earlier kernel is supervised; it is
    /// reported lost and never relaunched. Descendants it left running are
    /// identified by their wake marker and stopped.
    pub(super) fn recover_lost_agent_processes(&self, now: u64) -> Result<(), DaemonError> {
        self.recover_lost_agent_processes_with(
            now,
            super::agent_process_group::reap_orphans,
            crate::provider::managed_provider_isolation_required(),
        )
    }

    /// `reap` stops the orphans of the given wakes (wake id -> created at) and
    /// returns how many each had; it is a parameter so a failed cleanup can be tested.
    /// `isolated`: the managed PID namespace makes the scan complete; without it
    /// only processes carrying the wake marker are found.
    pub(super) fn recover_lost_agent_processes_with(
        &self,
        now: u64,
        reap: impl FnOnce(
            &std::collections::BTreeMap<String, u64>,
        ) -> std::io::Result<std::collections::BTreeMap<String, usize>>,
        isolated: bool,
    ) -> Result<(), DaemonError> {
        let monitor = &self.owned.agent_wakes;
        let lost: Vec<_> = self
            .owned
            .durable_state_store
            .agent_wakes(None, None)?
            .into_iter()
            .filter(|wake| {
                wake.kind == "process"
                    && matches!(wake.state.as_str(), "starting" | "running" | "cancelling")
                    && wake.created_at_ms < monitor.started_at_ms
                    && !monitor.processes.contains(&wake.id)
                    && self
                        .owned
                        .durable_state_store
                        .leased_wake_binding(&wake.id)
                        .is_ok_and(|binding| binding.is_none())
            })
            .collect();
        if lost.is_empty() {
            return Ok(());
        }
        let stopped = reap(
            &lost
                .iter()
                .map(|wake| (wake.id.clone(), wake.created_at_ms))
                .collect(),
        );
        for wake in lost {
            let mut orphans = match &stopped {
                Ok(stopped) => stopped.get(&wake.id).map(|count| format!("; {count} process(es) it left running were stopped and their exits confirmed")).unwrap_or_default(),
                Err(_) => "; escaped subtree settlement is unconfirmed after bounded cleanup; survivors may still be running and require operator cleanup".into(),
            };
            // Without the managed PID namespace, survivors are found only by
            // their inherited wake marker.
            if !isolated {
                orphans.push_str("; descendants that cleared their environment or have a live parent outside the watched session cannot be attributed and may still be running");
            }
            // Only the managed PID namespace makes an Ok scan complete.
            let outcome = match (&stopped, isolated) {
                (Ok(stopped), true) if stopped.contains_key(&wake.id) => LostWatch::Stopped,
                (Ok(_), true) => LostWatch::NotFound,
                (Ok(stopped), false) if stopped.contains_key(&wake.id) => LostWatch::StoppedSome,
                (Ok(_), false) => LostWatch::NoneAttributed,
                (Err(_), _) => LostWatch::Unconfirmed,
            };
            let report = lost_watch_report(&wake, now, outcome);
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::ProcessExited {
                    id: wake.id.clone(),
                    exit_code: None,
                    tail: format!("process_lost: {report}{orphans}"),
                    now,
                })?;
            self.wake_notice(&wake, format!("Wake alert: {report}{orphans}"));
            self.schedule_wake_delivery(&wake);
        }
        Ok(())
    }

    /// After a restart a driver-held source from an earlier kernel is either
    /// reattached by its driver or reported lost; it is never relaunched.
    pub(super) fn recover_driver_wakes(&self, now: u64) -> Result<(), DaemonError> {
        let monitor = &self.owned.agent_wakes;
        for wake in self.owned.durable_state_store.agent_wakes(None, None)? {
            if wake.kind == "process"
                || !matches!(wake.state.as_str(), "starting" | "running" | "cancelling")
                || wake.created_at_ms >= monitor.started_at_ms
            {
                continue;
            }
            let recovery = match monitor.drivers.get(&wake.kind) {
                Ok(driver) => driver.recover(&wake),
                Err(error) => Recovery::Lost(error.to_string()),
            };
            self.report_recovered_wake(&wake, now, recovery)?;
        }
        monitor.drivers.reconcile_ended();
        monitor.drivers_recovered.store(true, Ordering::Release);
        Ok(())
    }

    /// Dead-man check for driver-held sources, run by the lifecycle sweep.
    fn sweep_driver_liveness(&self, now: u64) -> Result<(), DaemonError> {
        let monitor = &self.owned.agent_wakes;
        let recovered = monitor.drivers_recovered.load(Ordering::Acquire);
        for wake in self.owned.durable_state_store.agent_wakes(None, None)? {
            if wake.kind == "process"
                || wake.state != "running"
                || (!recovered && wake.created_at_ms < monitor.started_at_ms)
            {
                continue;
            }
            let liveness = match monitor.drivers.get(&wake.kind) {
                Ok(driver) => driver.liveness(&wake),
                Err(error) => Liveness::Lost(error.to_string()),
            };
            let ended = match liveness {
                Liveness::Live => continue,
                Liveness::Lost(reason) => Recovery::Lost(reason),
                Liveness::Unsupervised(reason) => Recovery::Unsupervised(reason),
            };
            self.report_ended_wake(&wake, now, ended)?;
        }
        Ok(())
    }

    /// What a restart's recovery found for one source from an earlier kernel, told to its agent.
    pub(super) fn report_recovered_wake(
        &self,
        wake: &AgentWake,
        now: u64,
        recovery: Recovery,
    ) -> Result<(), DaemonError> {
        let Some((headline, reason, next)) = ended_report(recovery) else {
            return Ok(());
        };
        self.withdraw_owner_wait_card(wake);
        self.report_wake_end(
            wake,
            now,
            &format!("the kernel restarted: {reason}"),
            headline,
            next,
        )
    }

    /// A watch that ended without its source's answer, told to its agent with what to do next.
    pub(super) fn report_ended_wake(
        &self,
        wake: &AgentWake,
        now: u64,
        ended: Recovery,
    ) -> Result<(), DaemonError> {
        let Some((headline, reason, next)) = ended_report(ended) else {
            return Ok(());
        };
        self.report_wake_end(wake, now, &reason, headline, next)
    }

    #[cfg(test)]
    pub(super) fn report_lost_wake(
        &self,
        wake: &AgentWake,
        now: u64,
        reason: &str,
    ) -> Result<(), DaemonError> {
        self.report_wake_end(wake, now, reason, "was lost", LOST_NEXT_STEP)
    }

    fn report_wake_end(
        &self,
        wake: &AgentWake,
        now: u64,
        reason: &str,
        headline: &str,
        next: &str,
    ) -> Result<(), DaemonError> {
        let reason = crate::secret_redaction::redact_secrets(reason).into_owned();
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::WakeOccurred {
                id: wake.id.clone(),
                occurrence: format!("{}-lost", wake.id),
                kind: "source_lost_reported".into(),
                // The agent reads its inbox when woken: the next step travels with the outcome.
                payload: serde_json::json!({"reason": reason, "next": next}),
                summary: Some(format!("{headline}: {reason}")),
                end: Some(WakeEnd::Lost),
                now,
            })?;
        self.wake_notice(
            wake,
            format!(
                "Wake alert: '{}' {headline} ({reason}); it is not relaunched; {next}",
                wake.label
            ),
        );
        self.schedule_wake_delivery(wake);
        Ok(())
    }

    /// A failed writer reply can follow a successful commit. Only a new
    /// durable occurrence warrants delivery when the writer returned an error.
    pub(super) fn deliver_committed_wake(&self, before: &AgentWake) {
        match self.owned.durable_state_store.agent_wake(&before.id) {
            Ok(Some(wake)) if wake.last_sequence > before.last_sequence => {
                self.schedule_wake_delivery(&wake);
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, wake_id=%before.id,
                "could not reconcile an unconfirmed wake commit; the sweep retains delivery"),
        }
    }

    pub(super) fn schedule_wake_delivery(&self, wake: &AgentWake) {
        let state = self.clone();
        let (room, agent) = (wake.room_id.clone(), wake.agent_id.clone());
        let wake = wake.clone();
        tokio::spawn(async move {
            state.close_cards_following(&wake);
            let _ = Box::pin(state.deliver_agent_inbox(&room, &agent)).await;
            state.refresh_wake_projection(&room);
        });
    }

    pub(super) fn wake_notice(&self, wake: &AgentWake, text: String) {
        self.owned.record_notice_for_agent(
            &wake.room_id,
            None,
            Some(&wake.agent_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(&wake.room_id),
            crate::secret_redaction::redact_secrets(&text).into_owned(),
        );
        self.refresh_wake_projection(&wake.room_id);
    }

    fn notify_wake_owners(&self, wakes: Option<&[AgentWake]>, text: impl Fn(&AgentWake) -> String) {
        let all;
        let wakes = match wakes {
            Some(w) => w,
            None => {
                let stored = match self.owned.durable_state_store.agent_wakes(None, None) {
                    Ok(wakes) => wakes,
                    Err(_) => {
                        for session in self
                            .owned
                            .session_store
                            .list_non_ended_sessions_including_hidden()
                        {
                            self.owned.record_notice_for_agent(session.id(),None,None,
                                self.owned.attachment_store.list_session_attachment_ids(session.id()),
                                "Wake alert: durable wake state is unavailable; supervision is degraded and retrying");
                        }
                        return;
                    }
                };
                all = stored.into_iter().filter(armed).collect::<Vec<_>>();
                &all
            }
        };
        let mut seen = BTreeSet::new();
        for wake in wakes {
            if seen.insert((wake.room_id.clone(), wake.agent_id.clone())) {
                self.wake_notice(wake, text(wake));
            }
        }
    }

    pub(super) fn refresh_wake_projection(&self, room: &str) {
        if self.owned.session_snapshot(room).is_ok() {
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(room);
        }
        crate::transport::mcp_server::catalog_changed();
    }
}

/// The headline, reason and next step of a watch that ended without its source's answer; none for
/// one still watched.
fn ended_report(ended: Recovery) -> Option<(&'static str, String, &'static str)> {
    Some(match ended {
        Recovery::Reattached => return None,
        Recovery::Lost(reason) => ("was lost", reason, LOST_NEXT_STEP),
        Recovery::EndedUnwatched(reason) => (
            "ended while the kernel was down",
            reason,
            ENDED_UNWATCHED_NEXT_STEP,
        ),
        Recovery::Unsupervised(reason) => ("is no longer watched", reason, UNSUPERVISED_NEXT_STEP),
    })
}

/// What a watch lost across a cold restart tells its owner: when the process
/// was last seen, whether recovery stopped it or it ended while the kernel
/// was down, and (as #1757's `LOST_NEXT_STEP`) what to do.
fn lost_watch_report(wake: &AgentWake, now: u64, outcome: LostWatch) -> String {
    let seen = wake.verified_at_ms.unwrap_or(wake.created_at_ms);
    let (secs, clock) = (now.saturating_sub(seen) / 1000, (seen / 1000) % 86_400);
    let ago = match secs {
        0..=89 => format!("{secs} s"),
        90..=5_399 => format!("{} min", secs / 60),
        _ => format!("{} h", (secs + 1800) / 3600),
    };
    let (state, next) = match outcome {
        LostWatch::Stopped => ("the kernel restarted and stopped it and its exit is unknown", LOST_NEXT_STEP),
        LostWatch::NotFound => (
            "no process of it was found after the restart, so it ended while the kernel was down and its exit is unknown",
            ENDED_UNWATCHED_NEXT_STEP,
        ),
        // Survivors cannot be ruled out: never say the work is gone.
        LostWatch::StoppedSome => (
            "the kernel restarted and stopped the processes it could attribute to it, but cannot rule out others it started, so it may still be running and its exit is unknown",
            CHECK_FIRST,
        ),
        // It most likely ended unwatched, maybe after doing its work (a migration leaves no
        // survivor): finding none is no reason to run it again.
        LostWatch::NoneAttributed => (
            "no process of it was found after the restart, so it most likely ended while the kernel was down, but the kernel cannot rule out others it started, so it may still be running and its exit is unknown",
            "check for what remains first, then check its output and what it changed before deciding to run it again",
        ),
        LostWatch::Unconfirmed => (
            "the kernel restarted and could not confirm that it, or anything it started, has stopped, so it may still be running and its exit is unknown",
            "check for it and stop what remains before starting it again",
        ),
    };
    const CHECK_FIRST: &str =
        "check for what remains first; only then start it again and watch the new one";
    format!(
        "'{}' was last seen running at {:02}:{:02}:{:02} UTC ({ago} ago); {state}; {next}",
        wake.label,
        clock / 3600,
        clock % 3600 / 60,
        clock % 60
    )
}

/// What the restart's cleanup established about a lost watched process.
#[derive(Clone, Copy)]
enum LostWatch {
    /// Processes of the watch were found and stopped, exits confirmed.
    Stopped,
    /// The scan completed and found none of the watch's processes.
    NotFound,
    /// Without the managed PID namespace: some were stopped, but a descendant that
    /// cleared its marker or has a live outside parent cannot be attributed.
    StoppedSome,
    /// Without the managed PID namespace: none was attributed, none can be ruled out.
    NoneAttributed,
    /// The cleanup failed or timed out: survivors cannot be ruled out.
    Unconfirmed,
}

#[cfg(test)]
mod idle_pacing_tests {
    use super::*;

    #[test]
    fn deadline_clock_beats_immediately_then_paces_to_ten_seconds() {
        let monitor = AgentWakeMonitor::new();
        assert!(
            !monitor.deadline_clock_beat_due(1_000, false),
            "no armed deadlines must not beat the durable clock"
        );
        assert!(
            monitor.deadline_clock_beat_due(1_000, true),
            "first tick with an armed deadline must beat immediately"
        );
        monitor.record_deadline_clock_beat(1_000);
        assert!(
            !monitor.deadline_clock_beat_due(2_000, true),
            "1 s later must skip redundant SQLite fsync"
        );
        assert!(
            !monitor.deadline_clock_beat_due(10_999, true),
            "just before interval must still skip"
        );
        assert!(
            monitor.deadline_clock_beat_due(11_000, true),
            "after DEADLINE_CLOCK_BEAT_INTERVAL_MS must beat again"
        );
        monitor.record_deadline_clock_beat(11_000);
        assert!(!monitor.deadline_clock_beat_due(12_000, false));
        assert!(
            monitor.deadline_clock_beat_due(12_500, true),
            "re-arming after an empty tick must beat immediately"
        );
    }

    #[tokio::test]
    async fn wake_scheduler_parks_when_idle_and_wakes_immediately_when_timer_is_armed() {
        crate::test_support::isolated_env_test!();
        let state = crate::test_support::allocation::runtime_with_rooms(1);
        let mut config = state.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        state.owned.config_projection.update(config);
        assert_eq!(
            state.next_wake_scheduler_sleep(crate::session::unix_epoch_ms(), false),
            Duration::from_millis(IDLE_WAKE_TICK_MS),
            "completely idle scheduler must park for 30 s"
        );
        let task = tokio::spawn({
            let state = state.clone();
            async move { state.run_agent_wake_scheduler().await }
        });
        let wait_for_tick = || async {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                let tick = state
                    .owned
                    .agent_wakes
                    .scheduler_tick_ms
                    .load(Ordering::Acquire);
                if tick > 0 {
                    return tick;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "initial scheduler tick timed out"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let first_tick = wait_for_tick().await;
        tokio::time::sleep(Duration::from_millis(1_400)).await;
        let idle_tick = state
            .owned
            .agent_wakes
            .scheduler_tick_ms
            .load(Ordering::Acquire);
        assert_eq!(
            idle_tick, first_tick,
            "idle wake scheduler must park instead of waking every 1 s (first={first_tick}, after_idle={idle_tick})"
        );

        let now = crate::session::unix_epoch_ms();
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::SetDeadline {
                room: "room-idle".into(),
                agent: "agent-idle".into(),
                deadline: Some(now + 60_000),
            })
            .expect("arm deadline should succeed");
        let wake_deadline = std::time::Instant::now() + Duration::from_millis(600);
        let mut woke = false;
        while std::time::Instant::now() < wake_deadline {
            if state
                .owned
                .agent_wakes
                .scheduler_tick_ms
                .load(Ordering::Acquire)
                > first_tick
            {
                woke = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        task.abort();
        assert!(
            woke,
            "arming a durable deadline must wake the parked scheduler immediately via Notify"
        );
    }

    #[tokio::test]
    async fn completed_deadline_returns_wake_scheduler_to_idle_pacing() {
        crate::test_support::isolated_env_test!();
        let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests())
            .expect("the kernel should boot");
        let (session, agent) = {
            let mut sessions = crate::app::KernelSessionService::new(&mut app);
            let (session, _) = sessions
                .create_session(crate::session::CreateSessionRequest::new(
                    "workspace",
                    "worktree",
                ))
                .expect("the Room should be created");
            let agent = sessions
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    session.id(),
                    "dev-stub",
                ))
                .expect("the agent should spawn");
            (session, agent)
        };
        let state = crate::runtime::router::CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        let mut config = state.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        state.owned.config_projection.update(config);

        let now = crate::session::unix_epoch_ms();
        let deadline_ms = now + 150;
        state
            .set_agent_deadline(
                session.owner_user_id(),
                crate::local::SetAgentDeadlineRequest {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    deadline_ms: Some(deadline_ms),
                },
            )
            .await
            .expect("arming real deadline should succeed");
        assert!(
            state.next_wake_scheduler_sleep(now, false) <= Duration::from_millis(150),
            "armed future deadline must pace to fire on time"
        );

        // Reach the deadline without completing cleanup yet: unfinished cleanup must keep the
        // 1 s retry cadence instead of either spinning at 50 ms or parking for 30 s.
        state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::ReachDeadline {
                room: session.id().to_string(),
                agent: agent.id().to_string(),
                now: deadline_ms + 1,
                stopped: false,
            })
            .expect("reaching deadline should succeed");
        assert_eq!(
            state.next_wake_scheduler_sleep(deadline_ms + 1, false),
            Duration::from_millis(WAKE_TICK_MS),
            "unfinished deadline cleanup must retry at the 1 s cadence"
        );

        // Wait for wall-clock expiry, then run real deadline cleanup so the persisted Reached row
        // records stopped_at_ms.
        tokio::time::sleep(Duration::from_millis(180)).await;
        let after_expiry = crate::session::unix_epoch_ms().max(deadline_ms + 10);
        state
            .tick_agent_deadlines(after_expiry)
            .await
            .expect("real deadline cleanup should succeed");
        let persisted = state
            .owned
            .durable_state_store
            .agent_deadline(session.id(), agent.id())
            .expect("deadline lookup should succeed")
            .expect("completed deadline row remains persisted");
        assert_eq!(persisted.state, crate::local::AgentDeadlineState::Reached);
        assert!(
            persisted.stopped_at_ms.is_some(),
            "cleanup must record stopped_at_ms"
        );

        assert_eq!(
            state.next_wake_scheduler_sleep(after_expiry + 10, false),
            Duration::from_millis(IDLE_WAKE_TICK_MS),
            "completed Reached deadline must not prevent the wake scheduler from returning to 30 s idle pacing"
        );

        // Confirm the live scheduler task settles and stays parked with the completed deadline row
        // still persisted in SQLite.
        let task = tokio::spawn({
            let state = state.clone();
            async move { state.run_agent_wake_scheduler().await }
        });
        let boot_deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if state
                .owned
                .agent_wakes
                .scheduler_tick_ms
                .load(Ordering::Acquire)
                > 0
            {
                break;
            }
            assert!(
                std::time::Instant::now() < boot_deadline,
                "initial scheduler tick timed out"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Allow one pass to consume any stored Notify permit from ReachDeadline above.
        tokio::time::sleep(Duration::from_millis(150)).await;
        let settled_tick = state
            .owned
            .agent_wakes
            .scheduler_tick_ms
            .load(Ordering::Acquire);
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let after_idle_tick = state
            .owned
            .agent_wakes
            .scheduler_tick_ms
            .load(Ordering::Acquire);
        task.abort();
        assert_eq!(
            after_idle_tick, settled_tick,
            "live wake scheduler must stay parked after a completed deadline (settled={settled_tick}, after_idle={after_idle_tick})"
        );
    }
}
