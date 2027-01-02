// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A command that stands still: none of its processes has run for a while, or it has produced
//! no output while doing no real processor or storage work (row 2548).
//!
//! A command that only waits (for an input nobody gives it, for an answer that never comes) looks
//! like a working one: it is alive and its tool call is open. Two cases are caught:
//! - Dead-still (row 1964): none of its processes ran at all for [`STILL_AFTER_MS`] (10 minutes).
//! - Low-work quiet (row 2548): it wakes on timers or sockets with negligible processor and disk
//!   activity and produces no output for [`QUIET_AFTER_MS`] (15 minutes).
//!
//! A long silent build (row 2252) burns real processor time or writes meaningfully to storage, so
//! it never triggers a false card.
use std::collections::BTreeMap;

use super::{observation_for_key, Observation, ProcessSample};

/// How long no process of a command may have run for the person and the parent to hear of it.
pub const STILL_AFTER_MS: u64 = 10 * 60 * 1000;
/// How long a command with negligible processor/disk work and no output may run before the
/// person and the parent hear of it (clears 10-12 min silent remote builds while catching
/// multi-hour hung page tests and scripts that never exit).
pub const QUIET_AFTER_MS: u64 = 15 * 60 * 1000;
/// Sustained CPU work floor (5% of one core, or at least 500 ms over the first 10 s): a real
/// silent build stays well above this; a hung page test or script ticking on timers stays far
/// below it.
const ACTIVE_CPU_RATIO_DENOM: u64 = 20;
const ACTIVE_CPU_MIN_WINDOW_MS: u64 = 10_000;
/// A single-interval CPU burst (>= 2 s at >= 10% of one core) immediately marks a woken build
/// as active without letting short timer/GC ticks reset the quiet clock.
const ACTIVE_CPU_BURST_MS: u64 = 2_000;
const ACTIVE_CPU_BURST_RATIO_DENOM: u64 = 10;
/// Meaningful storage I/O thresholds that distinguish a disk-bound silent build/link/copy from
/// tiny heartbeats or logs.
const ACTIVE_DISK_WRITE_BURST_BYTES: u64 = 256 * 1024;
const ACTIVE_DISK_WRITE_WINDOW_BYTES: u64 = 1024 * 1024;
const ACTIVE_DISK_IO_WINDOW_BYTES: u64 = 4 * 1024 * 1024;
/// A deliberate `sleep` of at least this many seconds is treated as an intentional timed wait;
/// short sleeps inside a polling loop (`while :; do sleep 1; done`) do not mask a hung command.
const DELIBERATE_SLEEP_MIN_SECS: f64 = 60.0;
/// Maximum bytes read from the tail of a regular stdout/stderr log file to extract the last line.
#[cfg(target_os = "linux")]
const OUTPUT_FILE_TAIL_BYTES: u64 = 8 * 1024;

/// How often the processes are looked at: a look reads two small files per process.
fn look_every_ms() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return 300;
    }
    15_000
}

#[cfg(target_os = "linux")]
fn clock_ticks_per_second() -> u64 {
    static HERTZ: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *HERTZ.get_or_init(|| {
        // SAFETY: sysconf(_SC_CLK_TCK) is a read-only POSIX query.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        u64::try_from(hz).ok().filter(|v| *v > 0).unwrap_or(100)
    })
}

#[cfg(not(target_os = "linux"))]
fn clock_ticks_per_second() -> u64 {
    100
}

fn ticks_to_ms(ticks: u64) -> u64 {
    ticks.saturating_mul(1000) / clock_ticks_per_second()
}

/// What the processor did for a process so far: its own ticks (`utime + stime`), its reaped
/// children's ticks (`cutime + cstime`), and how often it was switched to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ran {
    pub time: u64,
    pub children_time: u64,
    pub switches: u64,
}

impl Ran {
    pub fn total_time(&self) -> u64 {
        self.time.saturating_add(self.children_time)
    }
}

/// When each command, by its top process, last ran or did real work.
#[derive(Default)]
pub struct Watch {
    looked_at_ms: u64,
    commands: BTreeMap<u32, Seen>,
}

/// What each process of a command did so far, since when none of them ran at all, and since when
/// the command tree has done no real processor or storage work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    process_id: String,
    unreadable: bool,
    ran: BTreeMap<u32, Ran>,
    /// Stable start timestamp (unix ms) captured when the command first entered the watch.
    started_at_ms: u64,
    since_ms: u64,
    quiet_since_ms: u64,
    quiet_cpu_ticks: u64,
    last_cpu_ticks: u64,
    quiet_written_bytes: u64,
    last_written_bytes: u64,
    quiet_io_bytes: u64,
    last_io_bytes: u64,
    pipe_writes: Option<u64>,
}

impl Watch {
    pub fn due(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.looked_at_ms) >= look_every_ms()
    }

    /// Looks at `commands` and returns since when each stands still. Each is a whole command with
    /// all its jobs: the shell of a pipeline, and its `tail`, rightly wait while a build runs.
    pub fn look(
        &mut self,
        commands: BTreeMap<u32, Vec<u32>>,
        samples: &[ProcessSample],
        now_ms: u64,
        ran: impl Fn(u32) -> Option<Ran>,
    ) -> BTreeMap<u32, Seen> {
        let prev_looked_at_ms = self.looked_at_ms;
        let dt_ms = now_ms.saturating_sub(prev_looked_at_ms);
        self.looked_at_ms = now_ms;
        let mut before = std::mem::take(&mut self.commands);
        let opencode = samples
            .iter()
            .any(|sample| sample.command == "opencode-pty");
        for (command, pids) in commands {
            // A process that cannot be read, or that deliberately sleeps for a set long time,
            // says nothing. Short sleeps in a polling loop (`while :; do sleep 1; done`) do not
            // exempt the command from low-work tracking, and a short-lived child exiting between
            // sampling and reading `/proc/<pid>/stat` must not evict the parent command or reset
            // its quiet clock (row 2820).
            let sleeps = samples.iter().any(|sample| {
                pids.contains(&sample.pid)
                    && sample.command == "sleep"
                    && is_deliberate_long_sleep(sample.pid)
            });
            if sleeps {
                continue;
            }
            let sample = samples.iter().find(|p| p.pid == command);
            let prev = before
                .remove(&command)
                .filter(|seen| sample.is_none_or(|p| p.process_id == seen.process_id));
            let Some((sample, top_ran)) = sample.and_then(|p| ran(command).map(|r| (p, r))) else {
                // A failed read is neither progress nor proof of a stall.
                // Keep the clocks but never raise a new question on it.
                if let Some(mut seen) = prev {
                    seen.unreadable = true;
                    self.commands.insert(command, seen);
                }
                continue;
            };
            let mut ran_map = BTreeMap::from([(command, top_ran)]);
            let mut child_vanished = false;
            let mut unreadable = false;
            for &pid in &pids {
                if pid == command {
                    continue;
                }
                match ran(pid) {
                    Some(stats) => {
                        ran_map.insert(pid, stats);
                    }
                    None => {
                        if let Some(last) = prev.as_ref().and_then(|seen| seen.ran.get(&pid)) {
                            ran_map.insert(pid, *last);
                            unreadable = true;
                        } else {
                            child_vanished = true;
                        }
                    }
                }
            }
            let ran = ran_map;
            let cpu_ticks: u64 = ran.values().map(Ran::total_time).sum();
            let (written_bytes, io_bytes) = pids.iter().fold((0u64, 0u64), |(w, io), pid| {
                if let Some(sample) = samples.iter().find(|s| s.pid == *pid) {
                    (
                        w.saturating_add(sample.disk_written_bytes.unwrap_or(0)),
                        io.saturating_add(sample.disk_io_bytes.unwrap_or(0)),
                    )
                } else {
                    (w, io)
                }
            });
            // After a timeout OpenCode stops streaming the tool's output. Its daemon
            // reads a pipe, so small writes leave no regular file or disk I/O to time.
            let pipe_writes = opencode.then(|| {
                pids.iter()
                    .filter_map(|pid| {
                        let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
                        io.lines().find_map(|line| {
                            line.strip_prefix("wchar:")?.trim().parse::<u64>().ok()
                        })
                    })
                    .fold(0u64, u64::saturating_add)
            });
            let wrote = prev
                .as_ref()
                .is_some_and(|seen| pipe_writes > seen.pipe_writes);
            let started_at_ms = prev.as_ref().map_or_else(
                || {
                    if sample.sampled_at_ms == 0 {
                        now_ms
                    } else {
                        sample.sampled_at_ms.saturating_sub(sample.age_ms)
                    }
                },
                |seen| seen.started_at_ms,
            );
            let since_ms = prev
                .as_ref()
                .filter(|seen| !wrote && !child_vanished && seen.ran == ran)
                .map_or(now_ms, |seen| seen.since_ms);
            let (quiet_since_ms, quiet_cpu_ticks, quiet_written_bytes, quiet_io_bytes) = match prev
            {
                None => (now_ms, 0, 0, 0),
                Some(prev) => {
                    let delta_ticks = cpu_ticks.saturating_sub(prev.last_cpu_ticks);
                    let delta_written = written_bytes.saturating_sub(prev.last_written_bytes);
                    let delta_io = io_bytes.saturating_sub(prev.last_io_bytes);
                    let next_quiet_ticks = prev.quiet_cpu_ticks.saturating_add(delta_ticks);
                    let next_quiet_written = prev.quiet_written_bytes.saturating_add(delta_written);
                    let next_quiet_io = prev.quiet_io_bytes.saturating_add(delta_io);
                    let delta_cpu_ms = ticks_to_ms(delta_ticks);
                    let quiet_cpu_ms = ticks_to_ms(next_quiet_ticks);
                    let elapsed_quiet_ms = now_ms.saturating_sub(prev.quiet_since_ms);
                    let active_cpu = quiet_cpu_ms.saturating_mul(ACTIVE_CPU_RATIO_DENOM)
                        >= elapsed_quiet_ms.max(ACTIVE_CPU_MIN_WINDOW_MS)
                        || (delta_cpu_ms >= ACTIVE_CPU_BURST_MS
                            && delta_cpu_ms.saturating_mul(ACTIVE_CPU_BURST_RATIO_DENOM) >= dt_ms);
                    let active_disk = delta_written >= ACTIVE_DISK_WRITE_BURST_BYTES
                        || next_quiet_written >= ACTIVE_DISK_WRITE_WINDOW_BYTES
                        || next_quiet_io >= ACTIVE_DISK_IO_WINDOW_BYTES;
                    if wrote || active_cpu || active_disk {
                        (now_ms, 0, 0, 0)
                    } else {
                        (
                            prev.quiet_since_ms,
                            next_quiet_ticks,
                            next_quiet_written,
                            next_quiet_io,
                        )
                    }
                }
            };
            self.commands.insert(
                command,
                Seen {
                    process_id: sample.process_id.clone(),
                    unreadable,
                    ran,
                    started_at_ms,
                    since_ms,
                    quiet_since_ms,
                    quiet_cpu_ticks,
                    last_cpu_ticks: cpu_ticks,
                    quiet_written_bytes,
                    last_written_bytes: written_bytes,
                    quiet_io_bytes,
                    last_io_bytes: io_bytes,
                    pipe_writes,
                },
            );
        }
        self.commands.clone()
    }
}

fn is_deliberate_long_sleep(pid: u32) -> bool {
    let Some(argv) = super::admission::arguments_of(pid) else {
        return true;
    };
    parse_sleep_duration_secs(&argv).is_none_or(|secs| secs >= DELIBERATE_SLEEP_MIN_SECS)
}

fn parse_sleep_duration_secs(argv: &[String]) -> Option<f64> {
    let mut total = 0.0f64;
    let mut saw_arg = false;
    for arg in argv.iter().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        saw_arg = true;
        if arg.eq_ignore_ascii_case("inf") || arg.eq_ignore_ascii_case("infinity") {
            return Some(f64::INFINITY);
        }
        let (num, mult) = match arg.as_bytes().last().copied() {
            Some(b's') => (&arg[..arg.len() - 1], 1.0),
            Some(b'm') => (&arg[..arg.len() - 1], 60.0),
            Some(b'h') => (&arg[..arg.len() - 1], 3600.0),
            Some(b'd') => (&arg[..arg.len() - 1], 86400.0),
            _ => (arg.as_str(), 1.0),
        };
        let value = num.parse::<f64>().ok()?;
        if !value.is_finite() || value < 0.0 {
            return None;
        }
        total += value * mult;
    }
    saw_arg.then_some(total)
}

/// Processor time (own + reaped children) and switches of `pid` so far; `None` where unreadable.
#[cfg(target_os = "linux")]
pub fn ran(pid: u32) -> Option<Ran> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command's name may hold spaces and parentheses: the fields start after its last one.
    let mut fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace().skip(11);
    let utime = fields.next()?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    let cutime = fields.next()?.parse::<u64>().ok()?;
    let cstime = fields.next()?.parse::<u64>().ok()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let switches = status
        .lines()
        .filter(|line| line.contains("ctxt_switches:"))
        .filter_map(|line| line.split_ascii_whitespace().nth(1)?.parse::<u64>().ok())
        .sum();
    Some(Ran {
        time: utime.saturating_add(stime),
        children_time: cutime.saturating_add(cstime),
        switches,
    })
}

/// Not told apart here: no command counts as standing still.
#[cfg(not(target_os = "linux"))]
pub fn ran(_pid: u32) -> Option<Ran> {
    None
}

/// A command that stands still: either none of its processes ran for [`STILL_AFTER_MS`], or it
/// produced no output with negligible processor/disk work for [`QUIET_AFTER_MS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillCommand {
    /// What stops this command and nothing else.
    pub process_id: String,
    pub command: String,
    /// When the command started (unix ms, stable across looks).
    pub started_at_ms: u64,
    pub since_ms: u64,
    /// True when the command still used a little processor time without output (row 2548);
    /// false when none of its processes ran at all (row 1964).
    pub quiet_without_output: bool,
    /// Redacted, single-line tail from the command's tool stream or redirected output file.
    pub last_output_line: Option<String>,
    /// Whether `process_id` names the command's own process. Otherwise only the call is certain:
    /// the person hears that it stands still, and nothing can be ended by this question.
    pub can_end: bool,
}

/// Names the question about a turn whose calls stayed with the previous kernel program.
const UNTOLD_CALL: &str = "call-before-the-kernel-changed";

/// Keep the last real tick on the test clock while the stall sweeps advance.
/// Only a command that has actually woken without resetting its quiet period qualifies.
#[cfg(all(target_os = "linux", any(test, feature = "test-support")))]
pub fn hold_ticking_command_at_for_test(key: &str, at: u64) -> Option<std::sync::mpsc::Sender<()>> {
    let state = observation_for_key(key)?;
    let resume = super::pause_sampling_for_key(key);
    let mut observation = state.lock().unwrap();
    let seen = observation
        .still
        .values_mut()
        .find(|seen| seen.since_ms > seen.quiet_since_ms)?;
    seen.since_ms = at;
    Some(resume)
}

/// The longest standing command of `key` that began at or after `started_after_ms`.
pub fn still_command_for_key(
    key: &str,
    started_after_ms: u64,
    now_ms: u64,
) -> Option<StillCommand> {
    still_command_for_key_with_output(
        key,
        started_after_ms,
        None,
        None,
        now_ms,
        &Default::default(),
    )
}

/// A turn can run several commands. Keep its outstanding question first
/// and skip answered commands before choosing the next one.
#[derive(Default)]
pub struct CommandDecisions<'a> {
    pub pending: Option<&'a StillCommand>,
    pub silenced: Vec<&'a str>,
}

/// Same as [`still_command_for_key`], incorporating the latest tool-stream output timestamp and
/// line so commands actively streaming output never trigger false cards and hung commands carry
/// their last output line.
pub fn still_command_for_key_with_output(
    key: &str,
    started_after_ms: u64,
    last_output_at_ms: Option<u64>,
    last_output_line: Option<String>,
    now_ms: u64,
    decisions: &CommandDecisions<'_>,
) -> Option<StillCommand> {
    let state = observation_for_key(key)?;
    let observation = state.lock().unwrap_or_else(|e| e.into_inner());
    still_command(
        key,
        &observation,
        started_after_ms,
        last_output_at_ms,
        last_output_line.as_deref(),
        now_ms,
        decisions,
    )
}

struct StandingQuery<'a> {
    started_after_ms: u64,
    tool_last_output_at_ms: Option<u64>,
    tool_last_output_line: Option<&'a str>,
    now_ms: u64,
    pending: Option<&'a StillCommand>,
}

fn standing_command(
    observation: &Observation,
    top: u32,
    seen: &Seen,
    matched: Option<&super::tool_commands::MatchedCommand>,
    query: &StandingQuery<'_>,
) -> Option<StillCommand> {
    let sample_of = |pid: u32| observation.samples.iter().find(|sample| sample.pid == pid);
    let sample = sample_of(top);
    if sample.is_some_and(|p| p.outlived || p.process_id != seen.process_id) {
        return None;
    }
    if seen.unreadable || sample.is_none() {
        return query
            .pending
            .filter(|p| p.process_id == seen.process_id)
            .cloned();
    }
    let sample = sample?;
    if sample.sampled_at_ms.saturating_sub(sample.age_ms) < query.started_after_ms {
        return None;
    }
    let tool_out = query.tool_last_output_at_ms.unwrap_or(0);
    let dead_still_since = seen.since_ms.max(tool_out);
    let quiet_since = seen.quiet_since_ms.max(tool_out);
    let dead_still = query.now_ms.saturating_sub(dead_still_since) >= STILL_AFTER_MS;
    let quiet_still = query.now_ms.saturating_sub(quiet_since) >= QUIET_AFTER_MS;
    if !dead_still && !quiet_still {
        return None;
    }
    let parts = observation
        .commands
        .iter()
        .filter(|command| seen.ran.contains_key(&command.pid))
        .collect::<Vec<_>>();
    // One the kernel itself holds or paused is told as that.
    if parts.iter().any(|command| {
        (command.root && matched.is_none())
            || observation.frozen.contains_key(&command.pid)
            || observation
                .admission
                .get(&command.pid)
                .is_some_and(|entry| entry.wait.is_some())
    }) {
        return None;
    }
    // What stands still is the program, not the shell around it; of several jobs the
    // whole line, as the agent wrote it.
    let shown = match (matched, parts.as_slice()) {
        (Some(command), _) => command.effective,
        (None, [command]) => command.effective,
        _ => top,
    };
    // Inspect regular-file stdout/stderr only after a command has crossed a threshold:
    // if it wrote to its log file recently, it is still producing output; otherwise, use
    // its last non-empty line when the provider did not stream tool output.
    let file_output = regular_output_file_status(
        observation.root,
        shown,
        seen.ran.keys().copied(),
        seen.started_at_ms,
        query.now_ms,
        query.tool_last_output_line.is_none(),
    );
    let file_mtime = file_output.as_ref().map(|info| info.mtime_ms).unwrap_or(0);
    let effective_dead_since = dead_still_since.max(file_mtime);
    let effective_quiet_since = quiet_since.max(file_mtime);
    let dead_still = query.now_ms.saturating_sub(effective_dead_since) >= STILL_AFTER_MS;
    let quiet_still = query.now_ms.saturating_sub(effective_quiet_since) >= QUIET_AFTER_MS;
    if !dead_still && !quiet_still {
        return None;
    }
    let (since_ms, quiet_without_output) = if dead_still {
        (effective_dead_since, false)
    } else {
        (effective_quiet_since, true)
    };
    let runs = super::admission::arguments_of(shown)
        .map(|argv| super::command_line(&argv))
        .filter(|line| !line.is_empty())
        .or_else(|| sample_of(shown).map(|sample| sample.command.clone()))
        .unwrap_or_else(|| sample.command.clone());
    let last_output_line = query
        .tool_last_output_line
        .map(str::to_owned)
        .or_else(|| file_output.and_then(|info| info.last_line));
    Some(StillCommand {
        process_id: sample.process_id.clone(),
        command: crate::secret_redaction::redact_secrets(&runs).into_owned(),
        started_at_ms: seen.started_at_ms,
        since_ms,
        quiet_without_output,
        last_output_line,
        can_end: true,
    })
}

pub(super) fn background_command_at(
    observation: &Observation,
    pid: u32,
    started_after_ms: u64,
    now_ms: u64,
) -> Option<StillCommand> {
    let seen = observation.still.get(&pid)?;
    let query = StandingQuery {
        started_after_ms,
        tool_last_output_at_ms: None,
        tool_last_output_line: None,
        now_ms,
        pending: None,
    };
    standing_command(observation, pid, seen, None, &query)
}

fn still_command(
    key: &str,
    observation: &Observation,
    started_after_ms: u64,
    tool_last_output_at_ms: Option<u64>,
    tool_last_output_line: Option<&str>,
    now_ms: u64,
    decisions: &CommandDecisions<'_>,
) -> Option<StillCommand> {
    let sample_of = |pid: u32| observation.samples.iter().find(|sample| sample.pid == pid);
    let query = StandingQuery {
        started_after_ms,
        tool_last_output_at_ms,
        tool_last_output_line,
        now_ms,
        pending: decisions.pending,
    };
    // How a command with this top process stands still, if it does.
    let standing = |top: &u32, seen: &Seen| {
        let matched = observation
            .matched
            .roots
            .get(top)
            .filter(|cmd| cmd.owns(key, &seen.process_id));
        standing_command(observation, *top, seen, matched, &query)
    };
    let pending = |id: &str| decisions.pending.filter(|p| p.process_id == id);
    let silenced = |id: &str| decisions.silenced.contains(&id);
    let untold = observation.untold.contains(key);
    let certain = observation.still.iter().filter_map(|(top, seen)| {
        let matched = observation
            .matched
            .roots
            .get(top)
            .filter(|cmd| cmd.owns(key, &seen.process_id));
        if observation.provider && matched.is_none() || silenced(&seen.process_id) {
            return None;
        }
        // Asked before its process was known: still the same question, and the same answer.
        let asked = matched.map(|cmd| cmd.call().question_id());
        if asked.as_deref().is_some_and(silenced) {
            return None;
        }
        let command = standing(top, seen)?;
        Some(
            asked
                .and_then(|id| pending(&id))
                .cloned()
                .unwrap_or(command),
        )
    });
    // Its process may be any of `candidates`. It stands still for certain once all of them do; a
    // question already asked stays while one of them does.
    let unsure = |id: String, candidates: Vec<u32>, command: String, started_at_ms: Option<u64>| {
        if silenced(&id) {
            return None;
        }
        let standing = candidates
            .iter()
            .map(|top| standing(top, observation.still.get(top)?))
            .collect::<Vec<_>>();
        if let Some(asked) = pending(&id) {
            let unreadable = candidates.iter().any(|top| {
                sample_of(*top).is_some()
                    && observation.still.get(top).is_some_and(|s| s.unreadable)
            });
            return (unreadable || standing.iter().any(Option::is_some)).then(|| asked.clone());
        }
        let all = standing.into_iter().collect::<Option<Vec<_>>>()?;
        let latest = all.into_iter().max_by_key(|command| command.since_ms)?;
        Some(StillCommand {
            process_id: id,
            command,
            started_at_ms: started_at_ms.unwrap_or(latest.started_at_ms),
            can_end: false,
            ..latest
        })
    };
    let by_call = observation
        .matched
        .unsure
        .iter()
        .filter(|unsure| unsure.of(key))
        // Several calls can share what they may be. One answer about that is an answer for all.
        .filter(|open| {
            !observation.matched.unsure.iter().any(|other| {
                other.of(key)
                    && other.candidates == open.candidates
                    && silenced(&other.call.question_id())
            })
        })
        .filter_map(|open| {
            unsure(
                open.call.question_id(),
                open.candidates.iter().copied().collect(),
                open.call.shown(),
                Some(open.call.started_at_ms()),
            )
        });
    // Of a step that does not tell its commands, each process is a command of its own, and so is
    // the question about it.
    let by_step = observation.matched.untold.iter().filter_map(|(run, top)| {
        let seen = (run == key).then(|| observation.still.get(top))??;
        if silenced(&seen.process_id) {
            return None;
        }
        Some(StillCommand {
            command: String::new(),
            can_end: false,
            ..standing(top, seen)?
        })
    });
    let by_turn = untold
        .then(|| {
            let begun = observation
                .commands
                .iter()
                .filter(|command| !command.root && observation.still.contains_key(&command.pid))
                .filter(|command| {
                    sample_of(command.pid).is_some_and(|sample| {
                        !sample.outlived
                            && sample.sampled_at_ms.saturating_sub(sample.age_ms)
                                >= started_after_ms
                    })
                })
                .map(|command| command.pid)
                .collect::<Vec<_>>();
            unsure(UNTOLD_CALL.to_owned(), begun, String::new(), None)
        })
        .flatten();
    let found = certain.chain(by_call).chain(by_step).chain(by_turn);
    found.min_by_key(|cmd| {
        (
            !decisions
                .pending
                .is_some_and(|p| p.process_id == cmd.process_id),
            cmd.since_ms,
        )
    })
}

struct RegularOutputFile {
    mtime_ms: u64,
    last_line: Option<String>,
}

/// Checks stdout/stderr file descriptors of the command's processes when redirected to a regular
/// file (never pipes, sockets, PTYs, or log files inherited from the kernel or provider harness).
/// Returns the newest non-empty output file's mtime and, when `read_tail` is true, its redacted
/// last non-empty line from at most the last 8 KiB.
#[cfg(target_os = "linux")]
fn regular_output_file_status(
    harness_root_pid: u32,
    preferred_pid: u32,
    pids: impl IntoIterator<Item = u32>,
    started_at_ms: u64,
    now_ms: u64,
    read_tail: bool,
) -> Option<RegularOutputFile> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::MetadataExt as _;
    use std::time::UNIX_EPOCH;

    // Exclude any regular file inherited from the kernel itself or the provider harness root
    // (such as a test runner's or daemon's own log file).
    let mut inherited = Vec::<(u64, u64)>::new();
    for base in [
        format!("/proc/{harness_root_pid}/fd"),
        "/proc/self/fd".to_owned(),
    ] {
        for fd in [1u8, 2u8] {
            if let Ok(meta) = std::fs::metadata(format!("{base}/{fd}")) {
                if meta.is_file() {
                    inherited.push((meta.dev(), meta.ino()));
                }
            }
        }
    }

    let mut ordered = vec![preferred_pid];
    for pid in pids {
        if pid != preferred_pid {
            ordered.push(pid);
        }
    }
    let min_mtime_ms = started_at_ms.saturating_sub(2_000);
    let mut best: Option<(u64, String, u64)> = None;
    for pid in ordered {
        for fd in [1u8, 2u8] {
            let path = format!("/proc/{pid}/fd/{fd}");
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            if inherited.contains(&(meta.dev(), meta.ino())) {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
                continue;
            };
            let mtime_ms = u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX);
            if mtime_ms < min_mtime_ms || mtime_ms > now_ms {
                continue;
            }
            if best.as_ref().is_none_or(|(prev, _, _)| mtime_ms > *prev) {
                best = Some((mtime_ms, path, meta.len()));
            }
        }
    }
    let (mtime_ms, path, len) = best?;
    let last_line = if read_tail {
        std::fs::File::open(&path).ok().and_then(|mut file| {
            let start = len.saturating_sub(OUTPUT_FILE_TAIL_BYTES);
            file.seek(SeekFrom::Start(start)).ok()?;
            let mut buf = Vec::with_capacity(len.saturating_sub(start) as usize);
            file.take(OUTPUT_FILE_TAIL_BYTES)
                .read_to_end(&mut buf)
                .ok()?;
            let text = String::from_utf8_lossy(&buf);
            crate::app::last_non_empty_output_line(&text)
        })
    } else {
        None
    };
    Some(RegularOutputFile {
        mtime_ms,
        last_line,
    })
}

#[cfg(not(target_os = "linux"))]
fn regular_output_file_status(
    _harness_root_pid: u32,
    _preferred_pid: u32,
    _pids: impl IntoIterator<Item = u32>,
    _started_at_ms: u64,
    _now_ms: u64,
    _read_tail: bool,
) -> Option<RegularOutputFile> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(pid: u32, command: &str) -> ProcessSample {
        ProcessSample {
            process_id: format!("process-{pid}"),
            pid,
            command: command.into(),
            resident_set_bytes: 0,
            cpu_millis: 0,
            disk_io_bytes: None,
            disk_written_bytes: None,
            deleted_open_bytes: 0,
            outlived: false,
            sampled_at_ms: 0,
            age_ms: 0,
        }
    }

    #[test]
    fn row3125_an_unreadable_command_for_one_round_keeps_its_quiet_clock() {
        let mut watch = Watch::default();
        let mut samples = [sample(10, "cat")];
        let mut look = |at, stats| {
            samples[0].sampled_at_ms = at;
            samples[0].age_ms = at - 1;
            watch.look(BTreeMap::from([(10, vec![10])]), &samples, at, |_| stats)
        };
        let start = look_every_ms();
        let first = look(start, Some(Ran::default()));
        let gap = look(start * 2, None);
        let again = look(start * 3, Some(Ran::default()));
        assert_eq!(again[&10].since_ms, first[&10].since_ms);
        assert_eq!(again[&10].quiet_since_ms, first[&10].quiet_since_ms);
        let mut observed = Observation {
            still: gap,
            samples: samples.to_vec(),
            ..Default::default()
        };
        let pending = StillCommand {
            process_id: samples[0].process_id.clone(),
            command: "cat".to_owned(),
            started_at_ms: 1,
            since_ms: start,
            quiet_without_output: false,
            last_output_line: None,
            can_end: true,
        };
        let read = |state: &Observation, decisions: &CommandDecisions<'_>| {
            still_command(
                "run",
                state,
                0,
                None,
                None,
                start + QUIET_AFTER_MS,
                decisions,
            )
        };
        assert!(read(&observed, &Default::default()).is_none());
        let mut decisions = CommandDecisions {
            pending: Some(&pending),
            silenced: vec![],
        };
        assert_eq!(read(&observed, &decisions).as_ref(), Some(&pending));
        observed.samples.clear();
        assert_eq!(read(&observed, &decisions).as_ref(), Some(&pending));
        decisions.silenced.push(&pending.process_id);
        assert!(read(&observed, &decisions).is_none());
        observed.samples = samples.to_vec();
        observed.still = again;
        assert!(read(&observed, &decisions).is_none());
        observed.samples[0].process_id.push_str("-reused");
        assert!(read(&observed, &Default::default()).is_none());
    }

    #[test]
    fn row3125_one_unreadable_pipeline_member_does_not_restart_the_wait() {
        let samples = [sample(10, "sh"), sample(11, "cat")];
        let mut watch = Watch::default();
        for step in 1..=3 {
            let at = step * look_every_ms();
            let seen = watch.look(BTreeMap::from([(10, vec![10, 11])]), &samples, at, |pid| {
                (step != 2 || pid != 11).then(Ran::default)
            });
            assert_eq!(seen[&10].since_ms, look_every_ms());
        }
    }

    #[test]
    fn row1964_only_a_command_none_of_whose_processes_ran_stands_still() {
        let samples = [
            sample(10, "bash"),
            sample(11, "grep"),
            sample(20, "bash"),
            sample(21, "sleep"),
            sample(30, "make"),
            sample(40, "gone"),
        ];
        let commands = BTreeMap::from([
            (10, vec![10, 11]),
            (20, vec![20, 21]),
            (30, vec![30]),
            (40, vec![40]),
        ]);
        let since = |seen: BTreeMap<u32, Seen>| {
            seen.into_iter()
                .map(|(top, seen)| (top, seen.since_ms))
                .collect::<BTreeMap<_, _>>()
        };
        let mut watch = Watch::default();
        assert!(watch.due(look_every_ms()));
        let look = |watch: &mut Watch, now: u64| {
            watch.look(commands.clone(), &samples, now, |pid| match pid {
                30 => Some(Ran {
                    time: 5,
                    children_time: 0,
                    switches: now,
                }),
                40 => None,
                _ => Some(Ran {
                    time: 5,
                    children_time: 0,
                    switches: 7,
                }),
            })
        };
        let first = 1_000_000;
        look(&mut watch, first);
        assert!(!watch.due(first + look_every_ms() - 1));
        let later = look(&mut watch, first + STILL_AFTER_MS);
        // The search waits; the sleep ends by itself; the build ran; the last cannot be read.
        assert_eq!(
            since(later),
            BTreeMap::from([(10, first), (30, first + STILL_AFTER_MS)])
        );
        // A part of a command that begins or ends is the command going on.
        let only = BTreeMap::from([(10, vec![10])]);
        let went_on = watch.look(only, &samples, first + 2_000_000, |_| {
            Some(Ran {
                time: 5,
                children_time: 0,
                switches: 7,
            })
        });
        assert_eq!(since(went_on), BTreeMap::from([(10, first + 2_000_000)]));
    }

    /// Two tool calls side by side, each a pipeline: in one a job works and `tail` is quiet, in
    /// the other nothing runs. The shell and `tail` of the first must not count as standing still.
    #[cfg(target_os = "linux")]
    #[test]
    fn row1964_a_quiet_part_of_a_working_pipeline_does_not_stand_still() {
        use std::process::Stdio;
        let mut provider = crate::process_spawn::command("sh")
            .args([
                "-c",
                "exec 3<&0; sh -c 'cat | tail -n 5' <&3 & sh -c 'timeout 40 sh -c \"while :; do :; done\" | tail -n 7' & wait",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let domain = super::super::PreparedDomain::for_tests()
            .start(provider.id())
            .unwrap();
        let key = "row1964-pipelines";
        domain.bind_key(key);
        let mut told = None;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let since = {
                let state = observation_for_key(key).expect("watched");
                let observation = state.lock().unwrap();
                let mut since = observation
                    .still
                    .values()
                    .map(|seen| seen.since_ms)
                    .collect::<Vec<_>>();
                since.sort_unstable();
                since
            };
            // Both are seen, and one of them has run again since the other stopped.
            if let [quiet, works] = since[..] {
                if works > quiet + 2 * look_every_ms() {
                    told = Some((
                        still_command_for_key(key, 0, quiet + STILL_AFTER_MS - 1),
                        still_command_for_key(key, 0, quiet + STILL_AFTER_MS),
                    ));
                    break;
                }
            }
        }
        provider.kill().unwrap();
        provider.wait().unwrap();
        drop(domain);
        let (before, after) = told.expect("each pipeline is one command");
        assert_eq!(before, None);
        assert_eq!(after.expect("one stands still").command, "cat | tail -n 5");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row1964_a_waiting_process_never_runs_and_a_polling_one_does() {
        use std::process::Stdio;
        let start = |script: &str| {
            crate::process_spawn::command("sh")
                .args(["-c", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut waits = start("read -r line");
        let mut polls = start("while :; do sleep 0.02; done");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let before = (ran(waits.id()).unwrap(), ran(polls.id()).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(300));
        let after = (ran(waits.id()).unwrap(), ran(polls.id()).unwrap());
        for child in [&mut waits, &mut polls] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert_eq!(before.0, after.0);
        assert_ne!(before.1, after.1);
    }

    #[test]
    fn row2548_low_cpu_ticking_command_stands_still_while_silent_build_does_not() {
        let mut samples = [
            sample(10, "node"),  // hung page test: ~0.04% CPU + continuous ctxt_switches
            sample(20, "rustc"), // silent CPU build (row 2252): ~40% CPU
            sample(30, "ld"),    // silent disk-bound linker (row 2252): 1% CPU + disk writes
            sample(40, "node"),  // hung script with one short 1s GC spike at 9 min
            sample(50, "cargo"), // build idle for 9 min, then wakes into 100% CPU burst
        ];
        let commands = BTreeMap::from([
            (10, vec![10]),
            (20, vec![20]),
            (30, vec![30]),
            (40, vec![40]),
            (50, vec![50]),
        ]);
        let mut watch = Watch::default();
        let t0 = 1_000_000u64;
        let step_ms = 15_000u64;
        let hz = clock_ticks_per_second();
        let mut cpu = BTreeMap::from([(10u32, 0u64), (20, 0), (30, 0), (40, 0), (50, 0)]);
        let mut switches = BTreeMap::from([(10u32, 1u64), (20, 1), (30, 1), (40, 1), (50, 1)]);

        // Initial look at t0.
        watch.look(commands.clone(), &samples, t0, |pid| {
            Some(Ran {
                time: cpu[&pid],
                children_time: 0,
                switches: switches[&pid],
            })
        });

        let mut last_seen = BTreeMap::new();
        for step in 1..=64u64 {
            let now = t0 + step * step_ms;
            // 10: hung page test (~1 tick every 5 steps = ~0.013% CPU, context switches every step).
            if step % 5 == 0 {
                *cpu.get_mut(&10).unwrap() += 1;
            }
            *switches.get_mut(&10).unwrap() += 30;
            // 20: silent CPU build (~40% of one core = 6s CPU per 15s step).
            *cpu.get_mut(&20).unwrap() += 6 * hz;
            *switches.get_mut(&20).unwrap() += 500;
            // 30: silent disk-bound linker (1% CPU, 512 KiB written every step).
            *cpu.get_mut(&30).unwrap() += hz / 7;
            *switches.get_mut(&30).unwrap() += 40;
            samples[2].disk_written_bytes = Some(step * 512 * 1024);
            // 40: hung script with one short 1s GC spike at step 36 (9 min).
            if step == 36 {
                *cpu.get_mut(&40).unwrap() += hz;
            }
            *switches.get_mut(&40).unwrap() += 15;
            // 50: idle for 9 min, then compiles at 100% CPU at step 36 (15s CPU in one step).
            if step >= 36 {
                *cpu.get_mut(&50).unwrap() += 15 * hz;
            }
            *switches.get_mut(&50).unwrap() += 10;

            last_seen = watch.look(commands.clone(), &samples, now, |pid| {
                Some(Ran {
                    time: cpu[&pid],
                    children_time: 0,
                    switches: switches[&pid],
                })
            });
        }
        let end = t0 + 64 * step_ms;
        // Hung page test (10) and hung script with 1s GC spike (40) both stayed quiet past QUIET_AFTER_MS.
        assert_eq!(last_seen[&10].quiet_since_ms, t0);
        assert!(end - last_seen[&10].quiet_since_ms >= QUIET_AFTER_MS);
        assert_eq!(last_seen[&40].quiet_since_ms, t0);
        assert!(end - last_seen[&40].quiet_since_ms >= QUIET_AFTER_MS);
        // Silent CPU build (20), silent disk-bound linker (30), and woken cargo build (50) all reset.
        assert_eq!(last_seen[&20].quiet_since_ms, end);
        assert_eq!(last_seen[&30].quiet_since_ms, end);
        assert_eq!(last_seen[&50].quiet_since_ms, end);
    }

    #[test]
    fn row2548_sleep_duration_parser_separates_polling_loops_from_long_sleeps() {
        let s = |args: &[&str]| args.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();
        assert!(
            parse_sleep_duration_secs(&s(&["sleep", "0.05"])).unwrap() < DELIBERATE_SLEEP_MIN_SECS
        );
        assert!(
            parse_sleep_duration_secs(&s(&["sleep", "1"])).unwrap() < DELIBERATE_SLEEP_MIN_SECS
        );
        assert!(
            parse_sleep_duration_secs(&s(&["sleep", "30s"])).unwrap() < DELIBERATE_SLEEP_MIN_SECS
        );
        assert!(
            parse_sleep_duration_secs(&s(&["sleep", "60"])).unwrap() >= DELIBERATE_SLEEP_MIN_SECS
        );
        assert!(
            parse_sleep_duration_secs(&s(&["sleep", "5m"])).unwrap() >= DELIBERATE_SLEEP_MIN_SECS
        );
        assert!(
            parse_sleep_duration_secs(&s(&["sleep", "1h"])).unwrap() >= DELIBERATE_SLEEP_MIN_SECS
        );
        assert!(parse_sleep_duration_secs(&s(&["sleep", "infinity"]))
            .unwrap()
            .is_infinite());
    }

    /// Row 2548 + Row 2252: side by side in a real process domain, a hung low-CPU script that
    /// printed its verdict to a log file and keeps waking on a timer IS reported with its last
    /// output line, while a silent CPU-busy build is NOT reported.
    #[cfg(target_os = "linux")]
    #[test]
    fn row2548_real_low_cpu_hung_command_reports_last_line_while_silent_busy_build_does_not() {
        use std::process::Stdio;
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("trial.log");
        let script = format!(
            "sh -c 'echo \"starting\"; echo \"VERDICT: PASS (r2548)\"; while :; do sleep 0.05; done' > {} 2>&1 & sh -c 'timeout 40 sh -c \"while :; do :; done\"' >/dev/null 2>&1 & wait",
            log_path.display()
        );
        let mut provider = crate::process_spawn::command("sh")
            .args(["-c", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let domain = super::super::PreparedDomain::for_tests()
            .start(provider.id())
            .unwrap();
        let key = "row2548-low-cpu-vs-build";
        domain.bind_key(key);
        let mut found = None;
        for _ in 0..200 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let state = observation_for_key(key).expect("watched");
            let mut observation = state.lock().unwrap();
            let mut entries = observation
                .still
                .iter()
                .map(|(top, seen)| (*top, seen.quiet_since_ms, seen.since_ms))
                .collect::<Vec<_>>();
            entries.sort_by_key(|(_, quiet, _)| *quiet);
            if let [(hung_top, hung_quiet, hung_since), (busy_top, busy_quiet, _)] = entries[..] {
                // The hung script keeps waking (since_ms advances) while doing no real work
                // (quiet_since_ms stays pinned); the silent CPU build keeps advancing quiet_since_ms.
                if hung_since > hung_quiet
                    && busy_quiet > hung_quiet + 2 * look_every_ms()
                    && log_path.exists()
                {
                    let at_quiet = hung_quiet + QUIET_AFTER_MS;
                    // Simulate that both processes kept running up to 5 s before `at_quiet`:
                    // the hung script only ticked (`since_ms` moved, `quiet_since_ms` stayed pinned),
                    // while the silent CPU build kept doing real work (`since_ms` and `quiet_since_ms` both moved).
                    observation.still.get_mut(&hung_top).unwrap().since_ms = at_quiet - 5_000;
                    let busy = observation.still.get_mut(&busy_top).unwrap();
                    busy.since_ms = at_quiet - 5_000;
                    busy.quiet_since_ms = at_quiet - 5_000;
                    let only_busy = still_command(
                        key,
                        &observation,
                        0,
                        None,
                        None,
                        hung_quiet + QUIET_AFTER_MS - 1,
                        &Default::default(),
                    );
                    let reported = still_command(
                        key,
                        &observation,
                        0,
                        None,
                        None,
                        at_quiet,
                        &Default::default(),
                    );
                    let suppressed_by_recent_output = still_command(
                        key,
                        &observation,
                        0,
                        Some(at_quiet - 60_000),
                        Some("still streaming"),
                        at_quiet,
                        &Default::default(),
                    );
                    found = Some((only_busy, reported, suppressed_by_recent_output));
                    break;
                }
            }
        }
        provider.kill().unwrap();
        provider.wait().unwrap();
        drop(domain);
        let (before, reported, suppressed) =
            found.expect("observed both hung low-CPU script and silent CPU build");
        assert_eq!(before, None, "must not fire before QUIET_AFTER_MS");
        assert_eq!(
            suppressed, None,
            "recent tool output must suppress quiet-command card"
        );
        let still = reported.expect("hung low-CPU command must be reported at QUIET_AFTER_MS");
        assert!(still.quiet_without_output);
        assert_eq!(
            still.last_output_line.as_deref(),
            Some("VERDICT: PASS (r2548)")
        );
        assert!(
            !still.command.contains("while :; do :; done"),
            "silent busy build must never be reported: {:?}",
            still
        );
    }

    /// Row 2820: a hung polling loop spawning short-lived children (such as `sleep 1` or `curl`)
    /// must not lose its `Watch` entry or reset `quiet_since_ms` when a child exits between
    /// sampling and reading `/proc/<child>/stat`.
    #[test]
    fn row2820_vanished_short_lived_child_does_not_reset_quiet_clock() {
        let mut samples = [
            sample(10, "sh"),
            sample(11, "curl"),
            sample(12, "curl"),
            sample(40, "gone"),
        ];
        let mut watch = Watch::default();
        let start = look_every_ms();
        let step_ms = 60_000u64;
        let mut last_seen = BTreeMap::new();
        for step in 0..=16u64 {
            let now = start + step * step_ms;
            for s in &mut samples {
                s.sampled_at_ms = now;
                s.age_ms = now - start;
            }
            // On odd steps, short-lived child 11/12 vanished right before `ran(pid)` ran.
            let child_pid = if step % 2 == 0 { 11 } else { 12 };
            let commands = BTreeMap::from([(10, vec![10, child_pid]), (40, vec![40])]);
            last_seen = watch.look(commands, &samples, now, |pid| match pid {
                10 => Some(Ran {
                    time: 5 + step,
                    children_time: step,
                    switches: 10 + step * 4,
                }),
                11 if step % 2 == 0 => Some(Ran {
                    time: 1,
                    children_time: 0,
                    switches: 2,
                }),
                // Child 12 vanished before `/proc/12/stat` was read; top PID 40 is unreadable.
                _ => None,
            });
        }
        assert!(
            !last_seen.contains_key(&40),
            "unreadable top PID must still be skipped"
        );
        let seen = &last_seen[&10];
        let end = start + 16 * step_ms;
        assert_eq!(
            seen.quiet_since_ms, start,
            "vanished short-lived child must not reset quiet_since_ms"
        );
        assert!(end - seen.quiet_since_ms >= QUIET_AFTER_MS);
        assert_eq!(
            seen.since_ms, end,
            "vanished child marks the command as not dead-still"
        );
    }
}
