//! A terminal's PTY, parser and readers share only this terminal's lock.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use tokio::sync::{oneshot, Notify};

use super::terminal::Terminal;
use super::types::{RoomTerminalEvent, TerminalScope};
use crate::error::DaemonError;
use crate::pty::PtyManager;

pub(super) struct TerminalOwner {
    pub scope: TerminalScope,
    pub title: String,
    exited: AtomicBool,
    /// Last observed work state while running. Starts conservatively `true`
    /// until observed idle so active terminals still fence Stop on lock
    /// contention, while routine idle pump/persist ticks do not invent work.
    busy: AtomicBool,
    state: Mutex<TerminalState>,
    pub output_changed: Notify,
    pub pump_wake: Notify,
}

pub(super) struct TerminalState {
    pub terminal: Terminal,
    pub pty: PtyManager,
    pub waiters: BTreeMap<String, oneshot::Sender<RoomTerminalEvent>>,
    pub next_wait: u64,
    pub active_until: Instant,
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
        Self {
            scope: terminal.record.scope.clone(),
            title: terminal.record.title.clone(),
            exited: AtomicBool::new(exited),
            busy: AtomicBool::new(!exited),
            state: Mutex::new(TerminalState {
                terminal,
                pty,
                waiters: BTreeMap::new(),
                next_wait: 0,
                active_until: Instant::now(),
                removed: false,
                end_answered: false,
                shutdown: false,
                handed_over: false,
            }),
            output_changed: Notify::new(),
            pump_wake: Notify::new(),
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
        self.busy.store(true, Ordering::Release);
    }

    pub fn record_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::Release);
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
            Err(std::sync::TryLockError::WouldBlock) => return self.busy.load(Ordering::Acquire),
            Err(std::sync::TryLockError::Poisoned(_)) => panic!("room terminal state poisoned"),
        };
        let terminal = &state.terminal;
        if state.removed || !terminal.is_running() {
            self.exited.store(true, Ordering::Release);
            self.busy.store(false, Ordering::Release);
            return false;
        }
        if terminal.is_busy(&state.pty) || terminal.driver.has_submission() {
            self.busy.store(true, Ordering::Release);
            return true;
        }
        let sweep = terminal.session_sweep;
        drop(state);
        let has_jobs = sweep.is_some_and(|sweep| sweep.has_jobs());
        self.busy.store(has_jobs, Ordering::Release);
        has_jobs
    }
}
