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

/// A provider process launched in its own session leads its own group: `leader`
/// and its birth `start` name that group for as long as the leader is unreaped.
pub(crate) fn record(leader: u32, start: String) -> ProviderExitGroup {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    records()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, (leader, start));
    ProviderExitGroup(id)
}

/// Kills every recorded group that still has exactly the members its leader's
/// session launched (never group 0 or 1, nor a reused or foreign one), and returns
/// how many were signalled. Only for the deadline exit: it does not wait or reap.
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
            ProcessWitness::session_leader(*leader, start.clone())
                .into_signals()
                .kill_group()
                .unwrap_or(false)
        })
        .count()
}
