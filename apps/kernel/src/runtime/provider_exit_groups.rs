//! The provider processes this kernel runs, readable when the shutdown deadline
//! exits the process. That exit skips the cleanup that ends providers, and a
//! service manager that stops only the kernel's own process (systemd
//! `KillMode=process`) ends nothing else.
//!
//! The record's lock is held only to add, change, drop or copy entries, never
//! across a signal or a read of `/proc`, so a stop stuck anywhere else cannot
//! hold it.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::runtime::owned_process_signals::ProcessWitness;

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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, witness);
    ProviderExitGroup(id)
}

/// Kills every process each record still owns: its witnessed processes, its
/// leader's group, other groups of the session (a terminal's foreground job)
/// and their descendants, each by its witnessed birth (never PID 0 or 1, nor a
/// reused or foreign process). Returns how many sessions were ended. Only for
/// the deadline exit: it does not wait or reap.
pub(crate) fn end_all() -> usize {
    let witnesses: Vec<_> = records()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    witnesses
        .into_iter()
        .filter(|witness| {
            let mut signals = witness.clone().into_signals();
            // A member that cannot be inspected must not keep the rest frozen.
            signals.kill_owned_processes().is_ok() || signals.kill_group().unwrap_or(false)
        })
        .count()
}
