//! Admission of immutable binary launches, before a user program exists.
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{admission, pool::Pool, MIB};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchWait {
    pub reason: admission::WaitReason,
    pub need_bytes: u64,
    pub free_bytes: u64,
}

/// One sample a launch was held for memory from: the pool's room and every
/// reservation taken out of it, so the waiting job can be told what holds it.
#[derive(Clone, Debug)]
pub(crate) struct MemoryHold {
    need: u64,
    declared: u64,
    free: u64,
    /// The room before reservations, already less `margin`.
    room: u64,
    /// The host's available memory (or a limited ancestor cgroup) set `room`,
    /// not the pool's ceiling.
    host_bound: bool,
    ceiling: u64,
    margin: u64,
    /// Predicted growth of admitted commands beyond their launch reservations.
    growth: u64,
    /// What each started launch still reserves beyond what it uses, by launch id.
    launches: Vec<(String, u64)>,
}

impl MemoryHold {
    /// The hold in words, naming the waiting job's agent's own launches by
    /// `own` (launch id to job id) and summing everyone else's.
    pub(crate) fn describe(&self, own: &std::collections::BTreeMap<String, String>) -> String {
        use super::waits::size;
        let why = if self.declared >= self.need {
            "its declared need"
        } else {
            "what its last run peaked at"
        };
        let pool = if self.host_bound {
            format!(
                "The host has {} available above a {} margin (MemAvailable, or a limited ancestor cgroup's headroom where lower)",
                size(self.room),
                size(self.margin)
            )
        } else {
            format!(
                "The pool has {} left of its {} ceiling after a {} margin and what its commands hold",
                size(self.room),
                size(self.ceiling),
                size(self.margin)
            )
        };
        let mut deductions = Vec::new();
        let mut others = (0usize, 0u64);
        for (id, bytes) in &self.launches {
            match own.get(id) {
                Some(job) => deductions.push(format!("{} by this agent's job {job}", size(*bytes))),
                None => others = (others.0 + 1, others.1.saturating_add(*bytes)),
            }
        }
        if others.0 > 0 {
            deductions.push(format!(
                "{} by {} other started command{}",
                size(others.1),
                others.0,
                if others.0 == 1 { "" } else { "s" }
            ));
        }
        if self.growth > 0 {
            deductions.push(format!(
                "{} for the predicted growth of running commands",
                size(self.growth)
            ));
        }
        let deductions = if deductions.is_empty() {
            "; nothing is reserved out of it.".to_string()
        } else {
            format!(
                "; reserved out of it, for needs not yet in use: {}.",
                deductions.join(", ")
            )
        };
        format!(
            "Held for memory: it needs {} ({why}) and {} is free. {pool}{deductions}",
            size(self.need),
            size(self.free),
        )
    }
}

pub(super) struct Reservation {
    pub(super) memory: u64,
    /// Predicted writes not yet consumed by this domain.
    pub(super) writes: u64,
    pub(super) volume: u64,
}

#[derive(Clone)]
pub(crate) struct LaunchAdmission(Arc<Pool>);

impl Default for LaunchAdmission {
    fn default() -> Self {
        Self(Pool::shared())
    }
}

pub(crate) struct LaunchPermit {
    admission: LaunchAdmission,
    id: String,
    key: String,
    peak: admission::Peak,
    observed: bool,
    reserved_volume_written: u64,
}

impl Drop for LaunchPermit {
    fn drop(&mut self) {
        {
            let mut launches = self
                .admission
                .0
                .launches
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            launches.remove(&self.id);
            self.admission
                .0
                .launch_generation
                .fetch_add(1, Ordering::AcqRel);
        }
        if self.observed {
            self.admission
                .0
                .ledger
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .peaks
                .record(
                    &self.key,
                    self.peak.clone(),
                    admission::light(self.admission.0.ceiling),
                );
        }
    }
}

impl LaunchPermit {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
    pub(crate) fn prepare(&self) -> std::io::Result<super::PreparedDomain> {
        let cap = super::configured_cap(
            std::env::var("CHARIOX_PROCESS_MEMORY_LIMIT_MIB")
                .ok()
                .as_deref(),
        )?;
        Ok(super::PreparedDomain::in_pool(
            &self.id,
            cap,
            self.admission.0.clone(),
        ))
    }

    pub(crate) fn observe(&mut self) {
        let samples = super::samples_for_key(&self.id);
        self.observed |= !samples.is_empty();
        let memory = samples.iter().map(|sample| sample.resident_set_bytes).sum();
        let writes: u64 = samples
            .iter()
            .map(|sample| admission::written(sample.pid))
            .sum();
        self.peak.memory = self.peak.memory.max(memory);
        self.peak.writes = self.peak.writes.max(writes);
        let mut destinations =
            std::collections::BTreeMap::<u64, (admission::ReceivingVolume, u64)>::new();
        let mut counted = std::collections::BTreeSet::new();
        for member in self.admission.0.members() {
            let member = member.lock().unwrap_or_else(|e| e.into_inner());
            if member.unit != self.id {
                continue;
            }
            for (pid, outputs) in &member.disk_writes {
                for output in outputs {
                    if !counted.insert((*pid, output.id)) {
                        continue;
                    }
                    let Some(volume) = admission::ReceivingVolume::capture(output) else {
                        continue;
                    };
                    let destination = destinations.entry(output.id).or_insert((volume, 0));
                    destination.1 = destination.1.saturating_add(output.written);
                }
            }
        }
        if let Some((volume, written)) = destinations.values().max_by_key(|(_, written)| *written) {
            if *written > self.peak.volume_writes {
                self.peak.volume = Some(volume.clone());
                self.peak.volume_writes = *written;
            }
        }
        let mut launches = self
            .admission
            .0
            .launches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(reservation) = launches.get_mut(&self.id) else {
            return;
        };
        let written = destinations
            .get(&reservation.volume)
            .map_or(0, |(_, written)| *written);
        let consumed = written.saturating_sub(self.reserved_volume_written);
        self.reserved_volume_written = self.reserved_volume_written.max(written);
        if consumed > 0 {
            reservation.writes = reservation.writes.saturating_sub(consumed);
            // A free-space read preceding this consumption cannot credit it.
            self.admission
                .0
                .launch_generation
                .fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl LaunchAdmission {
    #[cfg(test)]
    pub(crate) fn limited(memory: u64, free_disk: u64) -> Self {
        Self(Arc::new(Pool::with_volume(
            memory,
            Box::new(move |_| {
                Some(admission::Space {
                    id: 1,
                    free: free_disk,
                    total: free_disk.max(1),
                })
            }),
        )))
    }

    /// The most memory this machine can ever give commands, with nothing else running.
    pub(crate) fn capacity(&self) -> u64 {
        self.0.capacity()
    }

    /// Provider turns have no declared memory request. Hold a new turn only
    /// while the same physical-memory guard used by command admission is active.
    pub(crate) fn provider_memory_is_short(&self) -> bool {
        self.0.protection().memory && self.0.memory_emergency()
    }

    pub(crate) fn expected_memory(&self, argv: &[String], cwd: &Path) -> Option<u64> {
        let seen = admission::seen_argv(0, argv, Some(cwd.to_path_buf()));
        self.0
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peaks
            .get(&seen.key)
            .map(|peak| peak.memory)
            .filter(|memory| *memory > 0)
    }

    pub(crate) fn would_wait(
        &self,
        id: &str,
        argv: &[String],
        cwd: &Path,
        minimum_memory: u64,
    ) -> bool {
        self.reserve_logged(id, argv, cwd, false, minimum_memory, false)
            .is_err()
    }

    /// The sample that holds launch `id` for memory, while it waits.
    pub(crate) fn memory_hold(&self, id: &str) -> Option<MemoryHold> {
        self.0
            .launch_waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Launch `id` ended without starting: nothing of its hold stays.
    pub(crate) fn forget(&self, id: &str) {
        self.0
            .launch_waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub(crate) fn is_heavy(&self, argv: &[String], cwd: &Path) -> bool {
        let seen = admission::seen_argv(0, argv, Some(cwd.to_path_buf()));
        self.0
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peaks
            .get(&seen.key)
            .is_some_and(|peak| peak.memory >= admission::light(self.0.ceiling))
    }

    #[cfg(test)]
    pub(crate) fn reserve(
        &self,
        id: &str,
        argv: &[String],
        cwd: &Path,
        force: bool,
    ) -> Result<LaunchPermit, LaunchWait> {
        self.reserve_with_memory(id, argv, cwd, force, 0)
    }

    pub(crate) fn reserve_with_memory(
        &self,
        id: &str,
        argv: &[String],
        cwd: &Path,
        force: bool,
        minimum_memory: u64,
    ) -> Result<LaunchPermit, LaunchWait> {
        self.reserve_logged(id, argv, cwd, force, minimum_memory, true)
    }

    /// `decides`: a launch that will run (or wait) as asked, so what admission
    /// decides is logged; a probe (`would_wait`) logs nothing.
    fn reserve_logged(
        &self,
        id: &str,
        argv: &[String],
        cwd: &Path,
        force: bool,
        minimum_memory: u64,
        decides: bool,
    ) -> Result<LaunchPermit, LaunchWait> {
        let pool = &self.0;
        let protection = pool.protection();
        let seen = admission::seen_argv(0, argv, Some(cwd.to_path_buf()));
        loop {
            let generation = pool.launch_generation.load(Ordering::Acquire);
            let members = pool.members();
            let room = pool.room(&members);
            // Checking and inserting reservations is one transaction across binary
            // callers and observed-command admission.
            let ledger = pool.ledger.lock().unwrap_or_else(|e| e.into_inner());
            let expected = ledger.peaks.get(&seen.key).unwrap_or_default();
            let memory = expected.memory.max(minimum_memory).max(16 * MIB);
            let mut launches = pool.launches.lock().unwrap_or_else(|e| e.into_inner());
            let light = admission::light(pool.ceiling);
            let launch_memory = room.remaining(&launches);
            let reserved = ledger.reserved_memory(&members, light, &launch_memory);
            let disk_reserved = ledger.reserved_disk(&members, light, &launches, &*pool.volume);
            // Consumption is observed before free space. A completion or write
            // observation since the memory sample requires a fresh snapshot.
            let disk = (expected.exact == seen.exact)
                .then(|| expected.volume.as_ref()?.disk(&*pool.volume))
                .flatten();
            let expected_writes = disk.map_or(0, |_| expected.volume_writes);
            if generation != pool.launch_generation.load(Ordering::Acquire) {
                continue;
            }
            let free = room
                .memory
                .saturating_sub(reserved)
                .saturating_sub(launch_memory.values().copied().fold(0, u64::saturating_add));
            // A declared job books capacity before it has a PID. A command
            // whose last run peaked heavy waits when that peak does not fit
            // the room left and something heavy runs that can free it
            // (otherwise it starts: one command always makes progress). Other
            // ordinary commands wait only when physical memory is short.
            let heavy_known =
                expected.memory >= light && ledger.heavy_running(&members, light, &launches);
            if !force
                && protection.memory
                && (minimum_memory > 0 || heavy_known || pool.memory_emergency())
                && memory > free
            {
                let hold = MemoryHold {
                    need: memory,
                    declared: minimum_memory,
                    free,
                    room: room.memory,
                    host_bound: room.host_bound,
                    ceiling: pool.ceiling,
                    margin: pool.margin,
                    growth: reserved,
                    launches: launch_memory
                        .iter()
                        .filter(|(_, bytes)| **bytes > 0)
                        .map(|(id, bytes)| (id.clone(), *bytes))
                        .collect(),
                };
                let launch_reserved = hold
                    .launches
                    .iter()
                    .fold(0u64, |sum, (_, bytes)| sum.saturating_add(*bytes));
                let reserving = hold.launches.len();
                let first = decides
                    && pool
                        .launch_waiting
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id.to_string(), hold)
                        .is_none();
                if first {
                    crate::logging::info_with_fields(
                        "process_resources.admission",
                        format!(
                            "admission held (Memory): {}: {}",
                            admission::display(argv),
                            if minimum_memory > 0 {
                                "it declared a memory need above the room left in the pool"
                            } else if heavy_known {
                                "its last run peaked above the room left in the pool, so it waits before it starts"
                            } else {
                                "the machine is short of memory"
                            }
                        ),
                        serde_json::json!({
                            "decision": "held", "reason": "memory", "launch": id,
                            "command": admission::display(argv).chars().take(200).collect::<String>(),
                            "need_bytes": memory, "free_bytes": free,
                            "declared_bytes": minimum_memory,
                            "room_bytes": room.memory, "host_bound": room.host_bound,
                            "growth_reserved_bytes": reserved,
                            "launch_reserved_bytes": launch_reserved,
                            "reserving_launches": reserving,
                        }),
                    );
                }
                return Err(LaunchWait {
                    reason: admission::WaitReason::Memory,
                    need_bytes: memory,
                    free_bytes: free,
                });
            }
            if let Some(disk) = disk {
                let free = disk.above_floor().saturating_sub(
                    launches
                        .values()
                        .filter(|r| r.volume == disk.id)
                        .fold(0u64, |sum, r| sum.saturating_add(r.writes))
                        .saturating_add(disk_reserved.get(&disk.id).copied().unwrap_or(0)),
                );
                if !force && protection.disk && disk.below_floor() && expected_writes > free {
                    // Memory no longer holds it: its job is told only what holds it now.
                    if decides {
                        pool.launch_waiting
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(id);
                    }
                    return Err(LaunchWait {
                        reason: admission::WaitReason::Disk,
                        need_bytes: expected_writes,
                        free_bytes: free,
                    });
                }
            }
            if decides
                && pool
                    .launch_waiting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id)
                    .is_some()
            {
                crate::logging::info_with_fields(
                    "process_resources.admission",
                    format!(
                        "admission started (Memory): {}: {}",
                        admission::display(argv),
                        if force {
                            "the person started it now, whatever the room"
                        } else {
                            "the room it waited for is free"
                        }
                    ),
                    serde_json::json!({
                        "decision": "started", "reason": "memory", "launch": id,
                        "command": admission::display(argv).chars().take(200).collect::<String>(),
                        "need_bytes": memory, "free_bytes": free,
                        "forced": force,
                    }),
                );
            }
            launches.insert(
                id.to_string(),
                Reservation {
                    memory,
                    writes: expected_writes,
                    volume: disk.map_or(0, |d| d.id),
                },
            );
            pool.launch_generation.fetch_add(1, Ordering::AcqRel);
            return Ok(LaunchPermit {
                admission: self.clone(),
                id: id.to_string(),
                key: seen.key,
                peak: admission::Peak {
                    exact: seen.exact,
                    ..Default::default()
                },
                observed: false,
                reserved_volume_written: 0,
            });
        }
    }
}
