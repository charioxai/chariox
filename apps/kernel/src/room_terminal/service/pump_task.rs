//! Independent parse/render scheduling; the service only looks up owners.

use super::*;

pub(in crate::room_terminal) struct PumpWait {
    /// `None` when the terminal is completely settled and idle: sleep until
    /// `PtyOutputSignal` (new output or EOF) or `pump_wake` fires.
    sleep: Option<Duration>,
    pty_seq: Option<u64>,
    full_on_timer: bool,
}

#[cfg(test)]
impl PumpWait {
    pub(in crate::room_terminal) fn sleep_for_test(&self) -> Option<Duration> {
        self.sleep
    }
}

impl RoomTerminalService {
    pub(super) fn start_pump(&self, owner: &Arc<TerminalOwner>) {
        let runtime = self
            .inner
            .pump_runtime
            .get_or_init(tokio::runtime::Handle::current);
        let service = Arc::downgrade(&self.inner);
        let owner = Arc::downgrade(owner);
        runtime.spawn(async move {
            let mut last_full = Instant::now();
            let mut next_full = true;
            loop {
                let (Some(inner), Some(owner)) = (service.upgrade(), owner.upgrade()) else {
                    break;
                };
                let full = next_full || last_full.elapsed() >= PUMP_INTERVAL;
                if full {
                    last_full = Instant::now();
                }
                let pump_owner = owner.clone();
                // Parsing and scrollback rendering can use a whole CPU turn.
                // They must not occupy a Tokio transport/timer worker.
                let next_wait = tokio::task::spawn_blocking(move || {
                    RoomTerminalService { inner }.pump_terminal(&pump_owner, full)
                })
                .await
                .expect("terminal pump panicked");
                let Some(wait) = next_wait else {
                    break;
                };
                next_full = tokio::select! {
                    () = async {
                        match wait.sleep {
                            Some(duration) => tokio::time::sleep(duration).await,
                            None => std::future::pending::<()>().await,
                        }
                    } => wait.full_on_timer,
                    () = owner.pump_wake.notified() => false,
                    () = async {
                        match wait.pty_seq {
                            Some(seq) => owner.pty_output_signal.wait_for_change_after(seq).await,
                            None => std::future::pending::<()>().await,
                        }
                    } => false,
                };
            }
        });
    }

    pub(super) fn pump_soon(&self, owner: &TerminalOwner) {
        owner.pump_wake.notify_one();
    }

    #[cfg(test)]
    pub(in crate::room_terminal) fn pump_once(&self) {
        for owner in self.owners() {
            self.pump_terminal(&owner, true);
        }
    }

    pub(in crate::room_terminal) fn pump_terminal(
        &self,
        owner: &TerminalOwner,
        full: bool,
    ) -> Option<PumpWait> {
        #[cfg(test)]
        owner.record_pump_tick_for_test();
        let mut notifications = Vec::new();
        let mut wakes = Vec::new();
        let output_changed;
        let pty_seq;
        let sweep_if_idle;
        let mut sleep;
        let was_busy = owner.is_cached_busy();
        let mut full_ran = full;
        {
            let mut state = owner.lock();
            if state.removed || state.shutdown {
                return None;
            }
            if state.handed_over {
                return Some(PumpWait {
                    sleep: None,
                    pty_seq: None,
                    full_on_timer: true,
                });
            }
            // Capture the PTY output sequence before draining so any bytes read
            // concurrently or right after drain wake the pump without waiting
            // for a timer interval.
            pty_seq = Some(owner.pty_output_signal.sequence());
            let TerminalState {
                pty,
                terminal,
                waiters,
                ..
            } = &mut *state;
            let now = Instant::now();
            let pumped = if full {
                terminal.pump(pty, now)
            } else {
                let out = terminal.pump_output(pty, now);
                if out.output_closed {
                    // PTY reached EOF during a fast output wake: run the full
                    // pump immediately so process exit is never delayed.
                    full_ran = true;
                    let mut rest = terminal.pump(pty, now);
                    rest.output_changed |= out.output_changed;
                    rest.fired.extend(out.fired);
                    rest
                } else {
                    out
                }
            };
            output_changed = pumped.output_changed;
            if !pumped.fired.is_empty() {
                let screen_text = terminal.screen.visible_text();
                for (owner, kind) in pumped.fired {
                    let fired = event(terminal, owner.clone(), kind, screen_text.clone());
                    match waiters.remove(&owner.wake_id) {
                        Some(waiter) => wakes.push((waiter, fired)),
                        None => notifications.push(fired),
                    }
                }
            }
            self.publish_outside_jobs(terminal);
            self.persist_if_due(terminal, now);
            let is_running = terminal.is_running();
            let has_pending_io = terminal.pending_save.is_some()
                || terminal.pending_outside.is_some()
                || !terminal.outside_ends.is_empty();
            // Do not compute a sub-interval retry while a save is already in
            // flight, and never spin tighter than PUMP_INTERVAL when overdue.
            let next_persist = if terminal.pending_save.is_some() {
                None
            } else {
                terminal.unsaved_since.map(|since| {
                    PERSIST_INTERVAL
                        .checked_sub(now.duration_since(since))
                        .filter(|remaining| !remaining.is_zero())
                        .unwrap_or(PUMP_INTERVAL)
                })
            };
            let next_first_prompt = terminal
                .first_prompt_deadline
                .and_then(|deadline| deadline.checked_duration_since(now));
            let needs_unrun_settle = terminal.driver.lines_written() > terminal.commands_started;
            let active_running =
                output_changed || terminal.is_busy(pty) || terminal.driver.has_submission();
            if !is_running {
                owner.mark_exited();
                sweep_if_idle = None;
                sleep = if has_pending_io || terminal.unsaved_since.is_some() {
                    Some(PUMP_INTERVAL)
                } else {
                    None
                };
            } else if active_running {
                owner.mark_busy();
                sweep_if_idle = None;
                sleep = Some(PUMP_INTERVAL);
            } else {
                // Running and quiet at prompt: check for session background jobs
                // at most once while transitioning from busy to idle, never again
                // while remaining idle.
                sweep_if_idle = (full_ran && owner.is_cached_busy())
                    .then_some((terminal.session_sweep, owner.work_epoch()));
                let mut wait: Option<Duration> = None;
                let mut min_wait = |d: Duration| {
                    wait = Some(match wait {
                        Some(cur) => cur.min(d),
                        None => d,
                    });
                };
                if has_pending_io
                    || needs_unrun_settle
                    || terminal.exit_swept
                    || pumped.output_closed
                {
                    min_wait(PUMP_INTERVAL);
                }
                if let Some(d) = next_persist {
                    min_wait(d);
                }
                if let Some(d) = next_first_prompt {
                    min_wait(d);
                }
                if !full_ran && owner.is_cached_busy() {
                    min_wait(PUMP_INTERVAL);
                }
                sleep = wait;
            }
        }
        let mut is_busy_now = owner.is_cached_busy();
        if let Some((sweep, epoch)) = sweep_if_idle {
            let has_jobs = sweep.is_some_and(|sweep| sweep.has_jobs());
            is_busy_now = owner.record_sweep_work(epoch, has_jobs);
            if is_busy_now {
                sleep = Some(match sleep {
                    Some(cur) => cur.min(PUMP_INTERVAL),
                    None => PUMP_INTERVAL,
                });
            }
        }
        if owner.take_report_needed() || was_busy != is_busy_now {
            self.report_work();
        }
        if output_changed {
            owner.output_changed.notify_waiters();
        }
        for (waiter, fired) in wakes {
            let _ = waiter.send(fired);
        }
        for fired in notifications {
            self.inner.events.deliver(fired);
        }
        Some(PumpWait {
            sleep,
            pty_seq,
            full_on_timer: true,
        })
    }

    /// Stop under this terminal's lock. A pump that already cloned its handle
    /// sees `removed` before it can parse or queue a save after deletion.
    pub(super) fn stop_owner(
        &self,
        owner: &TerminalOwner,
        removed: bool,
    ) -> Result<(), DaemonError> {
        self.stop_owner_with(owner, removed, removed)
    }

    /// `end_released_jobs`: also end what the terminal's commands left running after it ended
    /// (an explicit close or the Room's end does; the kernel tidying an ended terminal's record
    /// does not, so a server an agent left running outlives the list entry).
    pub(super) fn stop_owner_with(
        &self,
        owner: &TerminalOwner,
        removed: bool,
        end_released_jobs: bool,
    ) -> Result<(), DaemonError> {
        let mut result = Ok(());
        let mut state = owner.lock();
        state.removed |= removed;
        let TerminalState {
            pty,
            terminal,
            waiters,
            ..
        } = &mut *state;
        if let Some(run_id) = &terminal.run_id {
            if let Some(sweep) = &terminal.session_sweep {
                sweep.stop();
            }
            // Close is one-shot: keep the real child in the existing bounded
            // reap owner until its exit is observed, before ending the terminal.
            let mut reaps = crate::pty::PtyShutdownReaps::default();
            if let Err(error) = pty
                .remove_process_with_reaps(run_id, Some(&mut reaps))
                .and_then(|_| reaps.finish())
            {
                crate::logging::error_with_fields(
                    "room_terminal.close",
                    "terminal process could not be removed",
                    serde_json::json!({"terminal_id": terminal.record.terminal_id, "error": error.to_string()}),
                );
                result = Err(error);
            }
            terminal.end(RoomTerminalOutcome::ProgramExited {
                exit_code: None,
                signal: None,
            });
        }
        if removed {
            waiters.clear();
        }
        if state.removed || !state.terminal.is_running() {
            owner.mark_exited();
        }
        let terminal_id = state.terminal.record.terminal_id.clone();
        drop(state);
        owner.pump_wake.notify_one();
        owner.output_changed.notify_waiters();
        if end_released_jobs {
            // The terminal's own process is gone; so is what its commands left running. The
            // pump released those jobs to the registry under this owner, which the PTY removal
            // above does not reach.
            crate::runtime::process_resources::end_owner(
                Some(owner.scope.process_key()),
                Some(
                    &crate::runtime::process_resources::SessionProcessOwner::Terminal(terminal_id),
                ),
            );
        }
        result
    }

    /// Keep ended records readable, but stop every per-terminal pump before
    /// saving the final screen.
    pub fn shutdown(&self) {
        let owners = {
            let _creation = self
                .inner
                .lifecycle
                .lock()
                .expect("terminal lifecycle poisoned");
            let mut state = self.lock();
            state.shutdown = true;
            state.terminals.values().cloned().collect::<Vec<_>>()
        };
        for owner in owners {
            self.pump_terminal(&owner, true);
            let pending = {
                let mut state = owner.lock();
                if state.removed {
                    continue;
                }
                state.shutdown = true;
                let handed_over = state.handed_over;
                let TerminalState {
                    pty,
                    terminal,
                    waiters,
                    ..
                } = &mut *state;
                waiters.clear();
                // A hot reload saved it running; the next program adopts its PTY.
                if handed_over {
                    continue;
                }
                if let Some(run_id) = &terminal.run_id {
                    if let Some(sweep) = &terminal.session_sweep {
                        sweep.stop();
                    }
                    if let Err(error) = pty.remove_process(run_id) {
                        crate::logging::error_with_fields(
                            "room_terminal.shutdown",
                            "terminal process could not be removed",
                            serde_json::json!({"terminal_id": terminal.record.terminal_id, "error": error.to_string()}),
                        );
                    }
                    terminal.end(RoomTerminalOutcome::KernelRestarted);
                }
                owner.mark_exited();
                terminal.unsaved_since = None;
                // Enqueue under the owner's lock so close cannot enqueue a
                // deletion before this final save and then be resurrected.
                self.inner.store.enqueue_save(&terminal.persisted_record())
            };
            owner.pump_wake.notify_one();
            owner.output_changed.notify_waiters();
            if let Err(error) = pending.and_then(|pending| pending.wait()) {
                crate::logging::error_with_fields(
                    "room_terminal.persist",
                    "terminal scrollback could not be saved",
                    serde_json::json!({"error": error.to_string()}),
                );
            }
        }
        self.report_work();
    }
    fn persist_if_due(&self, terminal: &mut Terminal, now: Instant) {
        if let Some(result) = terminal
            .pending_save
            .as_ref()
            .and_then(|pending| pending.try_result())
        {
            terminal.pending_save = None;
            if let Err(error) = result {
                terminal.unsaved_since.get_or_insert(now);
                crate::logging::error_with_fields(
                    "room_terminal.persist",
                    "terminal scrollback save failed; it will be retried",
                    serde_json::json!({"error": error.to_string()}),
                );
            }
        }
        if terminal.pending_save.is_some() {
            return;
        }
        let due = terminal.unsaved_since.is_some_and(|since| {
            !terminal.is_running() || now.duration_since(since) >= PERSIST_INTERVAL
        });
        if due {
            match self.inner.store.enqueue_save(&terminal.persisted_record()) {
                Ok(pending) => {
                    terminal.pending_save = Some(pending);
                    terminal.unsaved_since = None;
                }
                Err(error) => crate::logging::error_with_fields(
                    "room_terminal.persist",
                    "terminal scrollback save could not be queued; it will be retried",
                    serde_json::json!({"error": error.to_string()}),
                ),
            }
        }
    }
}
