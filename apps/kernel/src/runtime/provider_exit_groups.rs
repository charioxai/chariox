//! The provider processes this kernel runs, readable when the shutdown deadline
//! exits the process. That exit skips the cleanup that ends providers, and a
//! service manager that stops only the kernel's own process (systemd
//! `KillMode=process`) ends nothing else.
//!
//! Every provider process spawns under an [`Admission`], held across the OS
//! spawn and the record only, never across the provider's own setup. The stop's
//! start and the deadline exit close admission once each spawn in progress has
//! recorded its process, so no provider runs unrecorded when the exit reads the
//! records, and none starts after.
//!
//! The record's lock is held only to add, change, drop or copy entries, never
//! across a signal or a read of `/proc`, so a stop stuck anywhere else cannot
//! hold it.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock, RwLockReadGuard};

use crate::error::DaemonError;
use crate::runtime::owned_process_signals::ProcessWitness;

static CLOSED: RwLock<bool> = RwLock::new(false);

/// Held while one provider process spawns and is recorded.
pub(crate) struct Admission {
    _open: RwLockReadGuard<'static, bool>,
}

/// Refused once the kernel has begun to stop.
pub(crate) fn admit() -> Result<Admission, DaemonError> {
    let closed = CLOSED.read().unwrap_or_else(PoisonError::into_inner);
    if *closed {
        return Err(kernel_stopping());
    }
    Ok(Admission { _open: closed })
}

/// Returns once each spawn in progress has recorded its process; every later
/// one is refused.
pub(crate) fn close() {
    *CLOSED.write().unwrap_or_else(PoisonError::into_inner) = true;
}

pub(crate) fn kernel_stopping() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "provider_launch",
        message: "the kernel is stopping, so it starts no provider; retry after it starts again"
            .into(),
    }
}

fn records() -> &'static Mutex<BTreeMap<u64, ProcessWitness>> {
    static RECORDS: OnceLock<Mutex<BTreeMap<u64, ProcessWitness>>> = OnceLock::new();
    RECORDS.get_or_init(Default::default)
}

/// Kept with the provider process it names; dropping it forgets the process.
pub(crate) struct ProviderExitGroup(u64);

impl ProviderExitGroup {
    /// A launcher's helpers can outlive it: once it is reaped, only the births
    /// its owner witnessed still name them.
    pub(crate) fn update(&self, witness: ProcessWitness) {
        if let Some(record) = records()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&self.0)
        {
            *record = witness;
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
        .insert(id, witness);
    ProviderExitGroup(id)
}

/// Kills every process each record still owns: its witnessed processes, its
/// leader's group, other groups of the session (a terminal's foreground job)
/// and their descendants, each by its witnessed birth (never PID 0 or 1, nor a
/// reused or foreign process). Returns how many sessions were ended. Only for
/// the deadline exit, which has spent its budget: the sweep's cost does not grow
/// with the processes it ends (`owned_process_signals::end_witnessed`).
#[cfg(target_os = "linux")]
pub(crate) fn end_all() -> usize {
    close();
    let witnesses: Vec<_> = records()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    crate::runtime::owned_process_signals::end_witnessed(witnesses)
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
        let ended = end_witnessed(witnesses);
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
