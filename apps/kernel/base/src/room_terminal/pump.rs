// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! One tick of a running terminal: PTY output into the screen, shell exit,
//! foreground changes and the watches they fire.

use std::time::{Duration, Instant};

use super::events::{Fired, QUIET_BEFORE_WAITING};
use super::terminal::{ProgramEnd, Terminal};
use super::types::{RoomTerminalOutcome, TerminalActor};
use crate::pty::{PtyManager, PtyProcessState};

/// How long an idle shell may take to start a command that was queued as
/// typeahead while the previous one still ran.
const UNRUN_LINES_SETTLE: Duration = Duration::from_millis(400);

pub struct Pumped {
    pub output_changed: bool,
    pub output_closed: bool,
    pub fired: Fired,
}

impl Terminal {
    /// Only what the PTY printed. Cheap enough to run every few milliseconds
    /// while someone types; sampling the foreground program at that rate would
    /// count the shell's own start-up helpers as programs.
    pub fn pump_output(&mut self, pty: &mut PtyManager, now: Instant) -> Pumped {
        let mut pumped = Pumped {
            output_changed: false,
            output_closed: false,
            fired: Fired::new(),
        };
        if let Some(run_id) = self.run_id.clone() {
            let (changed, closed) = self.drain(pty, &run_id, now, &mut pumped.fired);
            pumped.output_changed = changed;
            pumped.output_closed = closed;
        }
        pumped
    }

    pub fn pump(&mut self, pty: &mut PtyManager, now: Instant) -> Pumped {
        let mut pumped = Pumped {
            output_changed: false,
            output_closed: false,
            fired: Fired::new(),
        };
        let Some(run_id) = self.run_id.clone() else {
            return pumped;
        };
        let (produced, output_closed) = self.drain(pty, &run_id, now, &mut pumped.fired);
        pumped.output_changed |= produced;
        pumped.output_closed = output_closed;
        if let Ok(PtyProcessState::Exited { exit_code, signal }) = pty.poll_process_state(&run_id) {
            // A job still in the session can hold the PTY open: the output
            // closes only once the sweep has ended it.
            if !self.exit_swept {
                self.exit_swept = true;
                if let Some(sweep) = self.session_sweep {
                    sweep.stop_soon();
                }
            }
            if !output_closed {
                return pumped;
            }
            let limit = pty.memory_limit_bytes(&run_id);
            let outside_end = crate::runtime::process_resources::outside_ended_for_key(&run_id);
            if limit.is_none() && !outside_end {
                pty.release_exited_process_jobs(
                    &run_id,
                    self.record.scope.process_key(),
                    crate::runtime::process_resources::SessionProcessOwner::Terminal(
                        self.record.terminal_id.clone(),
                    ),
                    match &self.record.opened_by {
                        TerminalActor::Agent(agent_id) => Some(agent_id.clone()),
                        TerminalActor::User => None,
                    },
                );
            }
            let _ = pty.remove_process(&run_id);
            self.record_program_end(ProgramEnd {
                output_offset: self.log.end_offset(),
                command: None,
                at: now,
                exit_code,
                signal: signal.clone(),
            });
            pumped.fired.extend(match limit {
                Some(limit_bytes) => self.watches.on_memory_limit(limit_bytes),
                None if outside_end => self.watches.on_outside_end(),
                None => self.watches.on_shell_exit(exit_code, signal.clone()),
            });
            self.end(match limit {
                Some(limit_bytes) => RoomTerminalOutcome::MemoryLimit { limit_bytes },
                None if outside_end => RoomTerminalOutcome::OutsideEnd,
                None => RoomTerminalOutcome::ProgramExited { exit_code, signal },
            });
            pumped.output_changed = true;
            return pumped;
        }
        // The login files' programs are nobody's commands: they get no number
        // and end no wait.
        let program_running = !self.shell_is_foreground(pty) && !self.starting(now);
        // Once the shell reports its commands, sampling would only race it.
        if !self.mark_tracking {
            let mut ended_command = None;
            if program_running && !self.program_running && !self.command_in_flight {
                self.commands_started += 1;
            }
            if self.program_running && !program_running {
                self.command_in_flight = false;
                self.driver.finish_submission(now);
                ended_command = Some(self.commands_started);
                self.record_program_end(ProgramEnd {
                    output_offset: self.log.end_offset(),
                    command: ended_command,
                    at: now,
                    exit_code: None,
                    signal: None,
                });
            }
            // A start mark alone is not an observed foreground program.
            // Only a real foreground transition can complete the fallback.
            if program_running || self.program_running {
                pumped
                    .fired
                    .extend(self.watches.on_foreground(program_running, ended_command));
            }
        }
        self.program_running = program_running;
        pumped.fired.extend(self.settle_unrun_lines(pty, now));
        if !self.at_prompt(pty, now)
            && !self.waiting_reported
            && now.duration_since(self.last_output_at) >= QUIET_BEFORE_WAITING
            && self.watches.is_waiting_for_input()
        {
            self.waiting_reported = true;
            pumped.fired.extend(self.watches.on_quiet_program());
        }
        pumped
    }

    /// Lines that never became commands leave the shell idle with the line
    /// count ahead of the commands. Once it has been quiet for a while no
    /// queued command is left to start, so waits stop expecting one.
    fn settle_unrun_lines(&mut self, pty: &PtyManager, now: Instant) -> Fired {
        // A line typed during the login files waits for the first prompt.
        if self.is_busy(pty) || self.starting(now) {
            return Fired::new();
        }
        let has_submission = self.driver.has_submission();
        if !has_submission && self.driver.lines_written() <= self.commands_started {
            return Fired::new();
        }
        // A quiet continuation prompt is not the end of a submitted command.
        // Keep both the driver and the line counts until the marked shell
        // reports a finish. Later unsubmitted keystrokes only extend the quiet time.
        let finish = self.driver.finish_since_last_submission();
        if has_submission && self.mark_tracking && finish.is_none() {
            return Fired::new();
        }
        let quiet_since = [
            self.driver.last_write(),
            self.last_program_end.as_ref().map(|end| end.at),
            finish,
        ]
        .into_iter()
        .flatten()
        .max();
        if quiet_since.is_some_and(|since| now.duration_since(since) < UNRUN_LINES_SETTLE) {
            return Fired::new();
        }
        self.driver.settle_lines(self.commands_started);
        self.driver.discard_submissions(false);
        self.watches
            .on_lines_settled(self.commands_started, self.last_program_end.as_ref())
    }

    fn drain(
        &mut self,
        pty: &mut PtyManager,
        run_id: &str,
        now: Instant,
        fired: &mut Fired,
    ) -> (bool, bool) {
        let mut produced = false;
        let (chunks, closed) = pty.drain_output_batch(run_id).unwrap_or_default();
        for chunk in chunks {
            fired.extend(self.apply_output(&chunk.bytes, now));
            produced = true;
        }
        (produced, closed)
    }
}
