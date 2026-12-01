//! The process groups of the provider processes this kernel runs, readable when
//! the shutdown deadline exits the process. That exit skips the cleanup that ends
//! providers, and a service manager that stops only the kernel's own process
//! (systemd `KillMode=process`) ends nothing else.
//!
//! The record's lock is held only to add, drop or copy entries, never across a
//! signal or a read of `/proc`, so a stop stuck anywhere else cannot hold it.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::runtime::owned_process_signals::ProcessWitness;

fn records() -> &'static Mutex<BTreeMap<u64, (u32, String)>> {
    static RECORDS: OnceLock<Mutex<BTreeMap<u64, (u32, String)>>> = OnceLock::new();
    RECORDS.get_or_init(Default::default)
}

/// Kept with the provider process it names; dropping it forgets the group.
pub(crate) struct ProviderExitGroup(u64);

impl Drop for ProviderExitGroup {
    fn drop(&mut self) {
        records()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// A provider process launched in its own session leads it: `leader` and its
/// birth `start` name that session for as long as the leader is unreaped.
pub(crate) fn record(leader: u32, start: String) -> ProviderExitGroup {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    records()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, (leader, start));
    ProviderExitGroup(id)
}

/// Kills every process each recorded leader's session still owns: its group,
/// other groups of the session (a terminal's foreground job) and their
/// descendants, each by its witnessed birth (never PID 0 or 1, nor a reused or
/// foreign process). Returns how many sessions were ended. Only for the
/// deadline exit: it does not wait or reap.
pub(crate) fn end_all() -> usize {
    let leaders: Vec<_> = records()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    leaders
        .into_iter()
        .filter(|(leader, start)| {
            let mut signals = ProcessWitness::session_leader(*leader, start.clone()).into_signals();
            // A member that cannot be inspected must not keep the rest frozen.
            signals.kill_owned_processes().is_ok() || signals.kill_group().unwrap_or(false)
        })
        .count()
}
