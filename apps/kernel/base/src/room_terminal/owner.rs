// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A terminal's PTY, parser and readers share only this terminal's lock.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use tokio::sync::{oneshot, Notify};

use super::terminal::Terminal;
use super::types::{RoomTerminalEvent, TerminalScope};
use crate::error::DaemonError;
use crate::pty::{PtyManager, PtyOutputSignal};

const BUSY_BIT: u64 = 1;
const EPOCH_STEP: u64 = 2;

pub struct TerminalOwner {
    pub scope: TerminalScope,
    pub title: String,
    exited: AtomicBool,
    /// Last observed work state while running, packed as `(epoch << 1) | busy`.
    /// Starts conservatively busy until observed idle so active terminals still
    /// fence Stop on lock contention, while routine idle pump/persist ticks do
    /// not invent work. Advancing `epoch` on every busy transition prevents a
    /// stale unlocked `session_sweep.has_jobs()` from clobbering `mark_busy()`.
    work_state: AtomicU64,
    /// Set whenever `BUSY_BIT` changes (including outside `pump_terminal`, e.g.
    /// via `has_running_work()`) so `pump_terminal` never skips `report_work()`.
    report_needed: AtomicBool,
    state: Mutex<TerminalState>,
    pub pty_output_signal: PtyOutputSignal,
    pub output_changed: Notify,
    pub interactive_wake: Notify,
    pub pump_wake: Notify,
    #[cfg(test)]
    pump_ticks: AtomicU64,
}

pub struct TerminalState {
    pub terminal: Terminal,
    pub pty: PtyManager,
    pub waiters: BTreeMap<String, oneshot::Sender<RoomTerminalEvent>>,
    pub next_wait: u64,
    /// Interactive typing flushes its echo without waiting for `GATHER_FRAME`.
    pub interactive_echo_until: Option<Instant>,
    pub removed: bool,
    /// A read was answered with this ended terminal's last byte and its end: a later read that
    /// starts at that byte is from a reader that was told the end before.
    pub end_answered: bool,
    pub shutdown: bool,
    /// A hot reload holds this terminal's output for the next kernel program.
    pub handed_over: bool,
}

impl TerminalOwner {
    pub fn new(terminal: Terminal, pty: PtyManager) -> Self {
        let exited = !terminal.is_running();
        let pty_output_signal = pty.output_signal();
        Self {
            scope: terminal.record.scope.clone(),
            title: terminal.record.title.clone(),
            exited: AtomicBool::new(exited),
            work_state: AtomicU64::new(u64::from(!exited)),
            report_needed: AtomicBool::new(false),
            state: Mutex::new(TerminalState {
                terminal,
                pty,
                waiters: BTreeMap::new(),
                next_wait: 0,
                interactive_echo_until: None,
                removed: false,
                end_answered: false,
                shutdown: false,
                handed_over: false,
            }),
            pty_output_signal,
            output_changed: Notify::new(),
            interactive_wake: Notify::new(),
            pump_wake: Notify::new(),
            #[cfg(test)]
            pump_ticks: AtomicU64::new(0),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, TerminalState> {
        self.state.lock().expect("room terminal state poisoned")
    }

    pub fn lock_open(&self) -> Result<MutexGuard<'_, TerminalState>, DaemonError> {
        let state = self.lock();
        if state.removed {
            return Err(super::service::refused(format!(
                "terminal `{}` was closed",
                state.terminal.record.terminal_id
            )));
        }
        Ok(state)
    }

    pub fn mark_busy(&self) {
        self.advance_work_state(true);
    }

    pub fn mark_exited(&self) {
        self.exited.store(true, Ordering::Release);
        self.advance_work_state(false);
    }

    /// Capture the current epoch while holding `self.lock()` so a later
    /// unlocked `session_sweep.has_jobs()` can clear `busy` only if no newer
    /// busy transition intervened.
    pub fn work_epoch(&self) -> u64 {
        self.work_state.load(Ordering::Acquire) & !BUSY_BIT
    }

    /// Apply the result of an unlocked `session_sweep.has_jobs()` started at
    /// `epoch`, returning whether the terminal is now observed busy.
    pub fn record_sweep_work(&self, epoch: u64, has_jobs: bool) -> bool {
        if has_jobs {
            self.mark_busy();
            return true;
        }
        match self.work_state.compare_exchange(
            epoch | BUSY_BIT,
            epoch,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                self.report_needed.store(true, Ordering::Release);
                false
            }
            Err(actual) => (actual & BUSY_BIT) != 0,
        }
    }

    fn advance_work_state(&self, busy: bool) {
        let mut current = self.work_state.load(Ordering::Acquire);
        loop {
            let next = (current & !BUSY_BIT).wrapping_add(EPOCH_STEP) | u64::from(busy);
            match self.work_state.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if ((current & BUSY_BIT) != 0) != busy {
                        self.report_needed.store(true, Ordering::Release);
                    }
                    return;
                }
                Err(actual) => current = actual,
            }
        }
    }

    pub(super) fn take_report_needed(&self) -> bool {
        self.report_needed.swap(false, Ordering::AcqRel)
    }

    pub fn is_cached_busy(&self) -> bool {
        (self.work_state.load(Ordering::Acquire) & BUSY_BIT) != 0
    }

    #[cfg(test)]
    pub(super) fn record_pump_tick_for_test(&self) {
        self.pump_ticks.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn pump_ticks_for_test(&self) -> u64 {
        self.pump_ticks.load(Ordering::Relaxed)
    }

    /// A busy parser is conservatively work. Checking a managed stop must
    /// never wait for another terminal's parsing or rendering.
    pub fn has_running_work(&self) -> bool {
        // A PTY never restarts in the same owner. Later rendering or persistence
        // locks must not turn its known exit into a new busy/idle activity cycle.
        if self.exited.load(Ordering::Acquire) {
            return false;
        }
        let state = match self.state.try_lock() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => return self.is_cached_busy(),
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("room terminal state poisoned"),
        };
        let terminal = &state.terminal;
        if state.removed || !terminal.is_running() {
            self.mark_exited();
            return false;
        }
        if terminal.is_busy(&state.pty) || terminal.driver.has_submission() {
            self.mark_busy();
            return true;
        }
        // Once the terminal settled idle with no background jobs, an idle shell
        // waiting on PTY input cannot create jobs without marking busy again.
        if !self.is_cached_busy() {
            return false;
        }
        let sweep = terminal.session_sweep;
        let epoch = self.work_epoch();
        drop(state);
        let has_jobs = sweep.is_some_and(|sweep| sweep.has_jobs());
        self.record_sweep_work(epoch, has_jobs)
    }
}
