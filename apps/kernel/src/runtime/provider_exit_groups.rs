//! The provider processes this kernel runs, readable when the shutdown deadline
//! exits the process. That exit skips the cleanup that ends providers, and a
//! service manager that stops only the kernel's own process (systemd
//! `KillMode=process`) ends nothing else.
//!
//! Every provider process spawns under an [`Admission`], which holds nothing
//! while the OS spawn runs: that spawn can wait on the shared spawn owner
//! without end, and the stop must not. Once the spawn returns, a [`Recording`]
//! covers only the record of its process. The stop's start closes admission
//! without waiting; the deadline exit waits only for the recordings in
//! progress, so a provider whose spawn has returned is recorded before the exit
//! reads the records.
//!
//! The record's lock is held only to add, change, drop or copy entries, never
//! across a signal or a read of `/proc`, so a stop stuck anywhere else cannot
//! hold it.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use crate::error::DaemonError;
use crate::runtime::owned_process_signals::ProcessWitness;

struct Gate {
    closed: bool,
    recording: usize,
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    closed: false,
    recording: 0,
});
static RECORDED: Condvar = Condvar::new();

fn gate() -> MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets one provider process spawn.
pub(crate) struct Admission(());

/// Refused once the kernel has begun to stop.
pub(crate) fn admit() -> Result<Admission, DaemonError> {
    if gate().closed {
        return Err(kernel_stopping());
    }
    Ok(Admission(()))
}

impl Admission {
    /// Call as soon as the spawn returned its process, and keep the result
    /// until the process is recorded.
    pub(crate) fn spawned(self) -> Recording {
        gate().recording += 1;
        Recording(())
    }
}

/// Held from a provider spawn's return until its process is recorded.
pub(crate) struct Recording(());

impl Drop for Recording {
    fn drop(&mut self) {
        gate().recording -= 1;
        RECORDED.notify_all();
    }
}

/// Every later admission is refused; waits for no spawn.
pub(crate) fn close() {
    gate().closed = true;
}

pub(crate) fn kernel_stopping() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider_launch",
        message: "the kernel is stopping, so it starts no provider; retry after it starts again"
            .into(),
    }
}

/// Handles the owner pinned, signalled at the deadline with no new descriptor.
#[cfg(target_os = "linux")]
type Held = crate::runtime::owned_process_signals::OwnedProcessHandles;
#[cfg(not(target_os = "linux"))]
type Held = ();

fn records() -> &'static Mutex<BTreeMap<u64, (ProcessWitness, Held)>> {
    static RECORDS: OnceLock<Mutex<BTreeMap<u64, (ProcessWitness, Held)>>> = OnceLock::new();
    RECORDS.get_or_init(Default::default)
}

/// Kept with the provider process it names; dropping it forgets the process.
pub(crate) struct ProviderExitGroup(u64);

impl ProviderExitGroup {
    /// A launcher's helpers can outlive it: once it is reaped, only the births
    /// its owner witnessed still name them. `held` are the owner's verified
    /// handles on them, usable when the kernel has no descriptor left.
    #[cfg(target_os = "linux")]
    pub(crate) fn update(&self, witness: ProcessWitness, held: &Held) {
        if let Some(record) = records()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&self.0)
        {
            *record = (witness, held.clone());
        }
    }
}

impl Drop for ProviderExitGroup {
    fn drop(&mut self) {
        records()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// `witness` names a provider process launched in its own session and the
/// processes its owner has seen it start.
pub(crate) fn record(witness: ProcessWitness) -> ProviderExitGroup {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    records()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id, (witness, Default::default()));
    ProviderExitGroup(id)
}

/// Kills every process each record still owns: its witnessed processes, its
/// leader's group, other groups of the session (a terminal's foreground job)
/// and their descendants, each by its witnessed birth (never PID 0 or 1, nor a
/// reused or foreign process). Returns how many sessions were ended. Only for
/// the deadline exit, which has spent its budget: the sweep's cost does not grow
/// with the processes it ends (`owned_process_signals::end_witnessed`). A spawn
/// still inside the OS spawn is not waited for, so its process is not seen.
#[cfg(target_os = "linux")]
pub(crate) fn end_all() -> usize {
    let mut gate = gate();
    gate.closed = true;
    // Only the record of a returned spawn: it reads `/proc` and inserts here.
    while gate.recording > 0 {
        gate = RECORDED.wait(gate).unwrap_or_else(PoisonError::into_inner);
    }
    drop(gate);
    let owners: Vec<_> = records()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    crate::runtime::owned_process_signals::end_witnessed(owners)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    use crate::runtime::owned_process_signals::{censuses_on_this_thread, end_witnessed};

    /// Each session leads a wide tree; the deadline sweep reads the host's
    /// process table a fixed number of times, not once per process or signal.
    #[test]
    fn the_deadline_sweep_ends_large_trees_in_many_sessions_with_a_few_censuses() {
        const SESSIONS: usize = 3;
        const CHILDREN: &str = "40";
        let mut leaders = Vec::new();
        let mut members = Vec::new();
        let mut witnesses = Vec::new();
        for _ in 0..SESSIONS {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args([
                    "-c",
                    "for i in $(seq \"$0\"); do sh -c 'exec sleep 302' & echo $!; done; echo ready; exec sleep 302",
                    CHILDREN,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            let mut leader = crate::process_spawn::spawn_command(command).unwrap();
            // As recorded at spawn: the leader alone; the sweep finds the rest.
            witnesses.push(
                crate::runtime::owned_process_signals::OwnedProcessSignals::for_session_child(
                    &leader,
                )
                .unwrap()
                .witness(),
            );
            members.push(leader.id());
            for line in std::io::BufReader::new(leader.stdout.take().unwrap()).lines() {
                let line = line.unwrap();
                if line == "ready" {
                    break;
                }
                members.push(line.parse().unwrap());
            }
            leaders.push(leader);
        }
        let before = censuses_on_this_thread();
        let ended = end_witnessed(
            witnesses
                .into_iter()
                .map(|witness| (witness, Default::default()))
                .collect(),
        );
        let censuses = censuses_on_this_thread() - before;
        for leader in &mut leaders {
            leader.wait().unwrap();
        }
        let running = |pid: &u32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while members.iter().any(|pid| running(pid)) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let survivors: Vec<_> = members.iter().copied().filter(|pid| running(pid)).collect();
        for pid in &survivors {
            // Only this test's own sleepers, still running a moment ago.
            unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
        }
        assert!(survivors.is_empty(), "{survivors:?} outlived the sweep");
        assert_eq!(ended, SESSIONS);
        assert!(
            censuses <= 3,
            "the sweep took {censuses} host-wide process censuses to end {} processes",
            members.len()
        );
    }
}
