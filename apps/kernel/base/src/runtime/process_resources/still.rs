//! A command that stands still: none of its processes has run for a while.
//!
//! A command that only waits (for an input nobody gives it, for an answer that never comes) looks
//! like a working one: it is alive and its tool call is open. What tells them apart is whether
//! any of its processes ran at all. A command that polls, keeps a connection open or sleeps in a
//! loop runs for a moment each time; one that stands still does not run once in ten minutes.
use std::collections::BTreeMap;

use super::{observation_for_key, Observation, ProcessSample};

/// How long no process of a command may have run for the person and the parent to hear of it.
pub const STILL_AFTER_MS: u64 = 10 * 60 * 1000;
/// How often the processes are looked at: a look reads two small files per process.
fn look_every_ms() -> u64 {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return 300;
    }
    15_000
}

/// What the processor did for a process so far: its time, and how often it was switched to.
type Ran = (u64, u64);

/// When each command, by its top process, last ran.
#[derive(Default)]
pub struct Watch {
    looked_at_ms: u64,
    commands: BTreeMap<u32, Seen>,
}

/// What each process of a command did so far, and since when none of them did more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    ran: BTreeMap<u32, Ran>,
    since_ms: u64,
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
        self.looked_at_ms = now_ms;
        let mut before = std::mem::take(&mut self.commands);
        for (command, pids) in commands {
            // A process that cannot be read, or that sleeps for a set time, says nothing.
            let sleeps = samples
                .iter()
                .any(|sample| pids.contains(&sample.pid) && sample.command == "sleep");
            let read = pids
                .iter()
                .map(|pid| ran(*pid).map(|ran| (*pid, ran)))
                .collect::<Option<BTreeMap<_, _>>>()
                .filter(|_| !sleeps);
            let Some(ran) = read else { continue };
            let since_ms = before
                .remove(&command)
                .filter(|seen| seen.ran == ran)
                .map_or(now_ms, |seen| seen.since_ms);
            self.commands.insert(command, Seen { ran, since_ms });
        }
        self.commands.clone()
    }
}

/// Processor time and switches of `pid` so far; `None` where they cannot be read.
#[cfg(target_os = "linux")]
pub fn ran(pid: u32) -> Option<Ran> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command's name may hold spaces and parentheses: the fields start after its last one.
    let fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace();
    let time = fields
        .skip(11)
        .take(2)
        .map(|ticks| ticks.parse::<u64>().ok())
        .sum::<Option<u64>>()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let switches = status
        .lines()
        .filter(|line| line.contains("ctxt_switches:"))
        .filter_map(|line| line.split_ascii_whitespace().nth(1)?.parse::<u64>().ok())
        .sum();
    Some((time, switches))
}

/// Not told apart here: no command counts as standing still.
#[cfg(not(target_os = "linux"))]
pub fn ran(_pid: u32) -> Option<Ran> {
    None
}

/// A command nothing of which has run since `since_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillCommand {
    /// What stops this command and nothing else.
    pub process_id: String,
    pub command: String,
    pub since_ms: u64,
}

/// The longest standing command of `key` that began at or after `started_after_ms`.
pub fn still_command_for_key(
    key: &str,
    started_after_ms: u64,
    now_ms: u64,
) -> Option<StillCommand> {
    let state = observation_for_key(key)?;
    let observation = state.lock().unwrap_or_else(|e| e.into_inner());
    still_command(&observation, started_after_ms, now_ms)
}

fn still_command(
    observation: &Observation,
    started_after_ms: u64,
    now_ms: u64,
) -> Option<StillCommand> {
    let sample_of = |pid: u32| observation.samples.iter().find(|sample| sample.pid == pid);
    observation
        .still
        .iter()
        .filter_map(|(top, seen)| {
            let sample = sample_of(*top).filter(|sample| !sample.outlived)?;
            if now_ms.saturating_sub(seen.since_ms) < STILL_AFTER_MS
                || sample.sampled_at_ms.saturating_sub(sample.age_ms) < started_after_ms
            {
                return None;
            }
            let parts = observation
                .commands
                .iter()
                .filter(|command| seen.ran.contains_key(&command.pid))
                .collect::<Vec<_>>();
            // One the kernel itself holds or paused is told as that.
            if parts.iter().any(|command| {
                command.root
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
            let shown = match parts[..] {
                [command] => command.effective,
                _ => *top,
            };
            let runs = super::admission::arguments_of(shown)
                .map(|argv| super::command_line(&argv))
                .filter(|line| !line.is_empty())
                .or_else(|| sample_of(shown).map(|sample| sample.command.clone()))
                .unwrap_or_else(|| sample.command.clone());
            Some(StillCommand {
                process_id: sample.process_id.clone(),
                command: crate::secret_redaction::redact_secrets(&runs).into_owned(),
                since_ms: seen.since_ms,
            })
        })
        .min_by_key(|command| command.since_ms)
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
                30 => Some((5, now)),
                40 => None,
                _ => Some((5, 7)),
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
        let went_on = watch.look(only, &samples, first + 2_000_000, |_| Some((5, 7)));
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
}
