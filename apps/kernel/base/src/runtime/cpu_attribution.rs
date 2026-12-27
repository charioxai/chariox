// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Lock-free per-subsystem CPU attribution with on-demand Linux OS thread merging.
//!
//! Hot paths enter [`CpuScope`] (or wrap async futures via [`instrument_future`]),
//! accumulating per-thread CPU microseconds into atomic counters with zero locks and
//! zero allocations. Snapshots are computed strictly on demand (never on a timer) and
//! on Linux merge `/proc/self/task/*/stat` so dedicated OS threads are never blind.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Instant;

use serde::{Deserialize, Serialize};

pub const SUBSYSTEM_COUNT: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum CpuSubsystem {
    ProviderRuns = 0,
    Mcp = 1,
    History = 2,
    Relay = 3,
    Pollers = 4,
    Durable = 5,
    Other = 6,
}

impl CpuSubsystem {
    pub const ALL: [Self; SUBSYSTEM_COUNT] = [
        Self::ProviderRuns,
        Self::Mcp,
        Self::History,
        Self::Relay,
        Self::Pollers,
        Self::Durable,
        Self::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderRuns => "provider_runs",
            Self::Mcp => "mcp",
            Self::History => "history",
            Self::Relay => "relay",
            Self::Pollers => "pollers",
            Self::Durable => "durable",
            Self::Other => "other",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubsystemCpuSnapshot {
    pub name: String,
    pub cpu_us: u64,
    pub cpu_ms: u64,
    pub window_cpu_ms: u64,
    pub cpu_percent_x10: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelCpuAttributionSnapshot {
    pub cpu_percent_x10: u32,
    pub window_ms: u64,
    pub total_cpu_ms: u64,
    pub thread_count: u32,
    pub tokio_worker_threads: u32,
    pub subsystems: Vec<SubsystemCpuSnapshot>,
}

static SUBSYSTEM_CPU_US: [AtomicU64; SUBSYSTEM_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

static CONFIGURED_TOKIO_WORKERS: AtomicU32 = AtomicU32::new(0);

/// Default Tokio worker thread cap for the kernel runtime so large-core hosts
/// do not spawn 64-128 kernel workers on top of per-runner runtimes.
pub fn default_tokio_worker_threads() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(2, 16)
}

pub fn record_tokio_worker_threads(workers: usize) {
    CONFIGURED_TOKIO_WORKERS.store(
        u32::try_from(workers).unwrap_or(u32::MAX),
        Ordering::Relaxed,
    );
}

pub fn tokio_worker_threads() -> u32 {
    let configured = CONFIGURED_TOKIO_WORKERS.load(Ordering::Relaxed);
    if configured > 0 {
        return configured;
    }
    tokio::runtime::Handle::try_current()
        .ok()
        .map(|handle| handle.metrics().num_workers())
        .filter(|&workers| workers > 0)
        .map(|workers| u32::try_from(workers).unwrap_or(u32::MAX))
        .unwrap_or_else(|| u32::try_from(default_tokio_worker_threads()).unwrap_or(4))
}

#[derive(Clone, Copy)]
struct ActiveScope {
    subsystem: CpuSubsystem,
    started_ns: u64,
}

#[derive(Default)]
struct ThreadCpuState {
    active: Option<ActiveScope>,
    rem_ns: [u32; SUBSYSTEM_COUNT],
}

thread_local! {
    static THREAD_CPU_STATE: RefCell<ThreadCpuState> = RefCell::new(ThreadCpuState::default());
}

/// Cheap RAII guard attributing the current OS thread's CPU time to `subsystem`.
///
/// `!Send` by construction so it cannot be held across `.await` points where a task
/// may migrate between worker threads; use [`instrument_future`] for async scopes.
pub struct CpuScope {
    previous: Option<CpuSubsystem>,
    _not_send: PhantomData<*const ()>,
}

impl CpuScope {
    #[inline]
    pub fn enter(subsystem: CpuSubsystem) -> Self {
        let now = thread_cpu_ns();
        let previous = THREAD_CPU_STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            let previous = if let Some(prev) = state.active {
                record_ns(
                    &mut state.rem_ns,
                    prev.subsystem,
                    now.saturating_sub(prev.started_ns),
                );
                Some(prev.subsystem)
            } else {
                None
            };
            state.active = Some(ActiveScope {
                subsystem,
                started_ns: now,
            });
            previous
        });
        Self {
            previous,
            _not_send: PhantomData,
        }
    }
}

impl Drop for CpuScope {
    #[inline]
    fn drop(&mut self) {
        let now = thread_cpu_ns();
        THREAD_CPU_STATE.with(|cell| {
            let mut state = cell.borrow_mut();
            if let Some(current) = state.active {
                record_ns(
                    &mut state.rem_ns,
                    current.subsystem,
                    now.saturating_sub(current.started_ns),
                );
            }
            state.active = self.previous.map(|subsystem| ActiveScope {
                subsystem,
                started_ns: now,
            });
        });
    }
}

#[inline]
fn record_ns(rem_ns: &mut [u32; SUBSYSTEM_COUNT], subsystem: CpuSubsystem, delta_ns: u64) {
    let idx = subsystem.index();
    let total_ns = delta_ns.saturating_add(u64::from(rem_ns[idx]));
    let whole_us = total_ns / 1_000;
    rem_ns[idx] = (total_ns % 1_000) as u32;
    if whole_us > 0 {
        SUBSYSTEM_CPU_US[idx].fetch_add(whole_us, Ordering::Relaxed);
    }
}

/// Zero-allocation future wrapper entering [`CpuScope`] around each `poll`.
pub struct CpuInstrumentedFuture<F> {
    subsystem: CpuSubsystem,
    inner: F,
}

pub fn instrument_future<F: Future>(subsystem: CpuSubsystem, inner: F) -> CpuInstrumentedFuture<F> {
    CpuInstrumentedFuture { subsystem, inner }
}

impl<F: Future> Future for CpuInstrumentedFuture<F> {
    type Output = F::Output;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let subsystem = self.subsystem;
        // SAFETY: `inner` is structurally pinned and never moved out of `self`.
        let inner = unsafe { self.map_unchecked_mut(|this| &mut this.inner) };
        let _scope = CpuScope::enter(subsystem);
        inner.poll(cx)
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "android"
))]
#[inline]
fn thread_cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid mutable pointer and CLOCK_THREAD_CPUTIME_ID is supported on these OSes.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    if rc != 0 || ts.tv_sec < 0 || ts.tv_nsec < 0 {
        return 0;
    }
    (ts.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.tv_nsec as u64)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "android"
)))]
#[inline]
fn thread_cpu_ns() -> u64 {
    // Never fall back to wall-clock time: blocked I/O waits would be misreported as CPU.
    0
}

const BUCKET_COUNT: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum DedicatedThreadBucket {
    DurableInstrumented = 0,
    DurableDisjoint = 1,
    HistoryDisjoint = 2,
    RelayDisjoint = 3,
    PollersDisjoint = 4,
    McpDisjoint = 5,
    ProviderRunsInstrumented = 6,
    ProviderRunsDisjoint = 7,
}

impl DedicatedThreadBucket {
    const fn index(self) -> usize {
        self as usize
    }
}

/// Maps Linux 15-char `comm` names of dedicated kernel OS threads into attribution buckets.
#[cfg(any(target_os = "linux", test))]
fn classify_thread_comm(comm: &str) -> Option<DedicatedThreadBucket> {
    match comm {
        "chariox-durable" => Some(DedicatedThreadBucket::DurableInstrumented),
        "chariox-event-l" => Some(DedicatedThreadBucket::DurableDisjoint),
        "chariox-history" => Some(DedicatedThreadBucket::HistoryDisjoint),
        "chariox-relay-s" => Some(DedicatedThreadBucket::RelayDisjoint),
        "chariox-sampler" | "chariox-process" | "chariox-stalls" | "chariox-wedge-w" => {
            Some(DedicatedThreadBucket::PollersDisjoint)
        }
        "chariox-stdio-m" => Some(DedicatedThreadBucket::McpDisjoint),
        "chariox-provide" => Some(DedicatedThreadBucket::ProviderRunsInstrumented),
        "chariox-codex-r" | "chariox-termina" => Some(DedicatedThreadBucket::ProviderRunsDisjoint),
        _ => None,
    }
}

/// Parses a `/proc/<pid>/stat` or `/proc/self/task/<tid>/stat` line into `(comm, utime + stime)`.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat_line(line: &str) -> Option<(&str, u64)> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = &line[open + 1..close];
    let rest = line.get(close + 1..)?.trim_start();
    // Fields after `)`: index 0 is state (field 3), index 11 is utime (field 14), index 12 is stime (field 15).
    let mut fields = rest.split_ascii_whitespace();
    let utime = fields.nth(11)?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    Some((comm, utime.saturating_add(stime)))
}

struct ProcCpuReading {
    process_cpu_us: u64,
    live_threads_cpu_us: u64,
    thread_count: u32,
    dedicated_live_tids: Vec<(u32, DedicatedThreadBucket, u64)>,
}

#[cfg(target_os = "linux")]
fn read_proc_cpu() -> ProcCpuReading {
    let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let ticks_per_sec = u64::try_from(clk_tck)
        .ok()
        .filter(|&v| v > 0)
        .unwrap_or(100);
    let ticks_to_us = |ticks: u64| ticks.saturating_mul(1_000_000) / ticks_per_sec;

    let process_cpu_us = crate::runtime::proc_file::text("/proc/self/stat")
        .ok()
        .and_then(|line| parse_proc_stat_line(&line).map(|(_, ticks)| ticks_to_us(ticks)))
        .unwrap_or(0);

    let mut live_threads_cpu_us = 0u64;
    let mut thread_count = 0u32;
    let mut dedicated_live_tids = Vec::new();

    if let Ok(entries) = std::fs::read_dir("/proc/self/task") {
        for entry in entries.flatten() {
            let Some(tid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            thread_count = thread_count.saturating_add(1);
            let Ok(stat) = crate::runtime::proc_file::text(entry.path().join("stat")) else {
                continue;
            };
            let Some((comm, ticks)) = parse_proc_stat_line(&stat) else {
                continue;
            };
            let cpu_us = ticks_to_us(ticks);
            live_threads_cpu_us = live_threads_cpu_us.saturating_add(cpu_us);
            if let Some(bucket) = classify_thread_comm(comm) {
                dedicated_live_tids.push((tid, bucket, cpu_us));
            }
        }
    }

    ProcCpuReading {
        process_cpu_us,
        live_threads_cpu_us,
        thread_count: thread_count.max(1),
        dedicated_live_tids,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn read_proc_cpu() -> ProcCpuReading {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `usage` is valid writable storage for `getrusage(RUSAGE_SELF)`.
    let process_cpu_us = if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0 {
        let usage = unsafe { usage.assume_init() };
        let timeval_us = |tv: libc::timeval| -> u64 {
            if tv.tv_sec < 0 || tv.tv_usec < 0 {
                return 0;
            }
            (tv.tv_sec as u64)
                .saturating_mul(1_000_000)
                .saturating_add(tv.tv_usec as u64)
        };
        timeval_us(usage.ru_utime).saturating_add(timeval_us(usage.ru_stime))
    } else {
        0
    };
    ProcCpuReading {
        process_cpu_us,
        live_threads_cpu_us: 0,
        thread_count: 1,
        dedicated_live_tids: Vec::new(),
    }
}

#[cfg(not(unix))]
fn read_proc_cpu() -> ProcCpuReading {
    ProcCpuReading {
        process_cpu_us: 0,
        live_threads_cpu_us: 0,
        thread_count: 1,
        dedicated_live_tids: Vec::new(),
    }
}

struct SnapshotHistory {
    sampled_at: Instant,
    total_cpu_us: u64,
    subsystem_us: [u64; SUBSYSTEM_COUNT],
    seen_tids: BTreeMap<u32, (DedicatedThreadBucket, u64)>,
    exited_bucket_us: [u64; BUCKET_COUNT],
}

static SNAPSHOT_HISTORY: OnceLock<Mutex<Option<SnapshotHistory>>> = OnceLock::new();

/// Reconciles per-subsystem cumulative totals and window deltas against the authoritative
/// OS process CPU clock so late attribution of in-flight scopes moves CPU out of `other`
/// without ever inflating `total_cpu_us` or window percentages.
fn reconcile_totals_and_window(
    mut subsystem_us: [u64; SUBSYSTEM_COUNT],
    scoped_other_us: u64,
    proc_process_cpu_us: u64,
    proc_live_threads_cpu_us: u64,
    prev: Option<(u64, [u64; SUBSYSTEM_COUNT])>,
) -> (u64, [u64; SUBSYSTEM_COUNT], u64, [u64; SUBSYSTEM_COUNT]) {
    let other_idx = CpuSubsystem::Other.index();
    if let Some((_, prev_sub)) = prev {
        for idx in 0..other_idx {
            subsystem_us[idx] = subsystem_us[idx].max(prev_sub[idx]);
        }
    }

    let attributed_us: u64 = subsystem_us[..other_idx]
        .iter()
        .copied()
        .fold(0u64, u64::saturating_add);
    let prev_total = prev.map_or(0, |(t, _)| t);
    // Keep the process clock authoritative: only raise total above the OS reading if
    // attributed scopes exceed it (e.g., coarse 10ms /proc tick granularity). Never
    // clamp `other` to its previous value, because late flush of an in-flight scope
    // reclassifies CPU from `other` into its subsystem rather than adding new CPU.
    let total_cpu_us = proc_process_cpu_us
        .max(proc_live_threads_cpu_us)
        .max(attributed_us.saturating_add(scoped_other_us))
        .max(prev_total);
    subsystem_us[other_idx] = total_cpu_us.saturating_sub(attributed_us);

    let Some((prev_total_us, prev_sub)) = prev else {
        return (total_cpu_us, subsystem_us, 0, [0u64; SUBSYSTEM_COUNT]);
    };

    let window_total_us = total_cpu_us.saturating_sub(prev_total_us);
    let mut window_sub = [0u64; SUBSYSTEM_COUNT];
    let mut sum_attr_delta = 0u64;
    for idx in 0..other_idx {
        let delta = subsystem_us[idx].saturating_sub(prev_sub[idx]);
        window_sub[idx] = delta;
        sum_attr_delta = sum_attr_delta.saturating_add(delta);
    }
    if sum_attr_delta <= window_total_us {
        window_sub[other_idx] = window_total_us.saturating_sub(sum_attr_delta);
    } else if window_total_us == 0 {
        window_sub = [0u64; SUBSYSTEM_COUNT];
    } else {
        // Late attribution of pre-window in-flight work exceeded new CPU in this window:
        // scale subsystem window deltas proportionally so their sum fits `window_total_us`.
        let mut assigned = 0u64;
        for delta in &mut window_sub[..other_idx] {
            let scaled =
                (u128::from(*delta) * u128::from(window_total_us)) / u128::from(sum_attr_delta);
            let value = u64::try_from(scaled).unwrap_or(0);
            *delta = value;
            assigned = assigned.saturating_add(value);
        }
        window_sub[other_idx] = window_total_us.saturating_sub(assigned);
    }
    (total_cpu_us, subsystem_us, window_total_us, window_sub)
}

fn percent_x10(window_cpu_us: u64, window_us: u64) -> u32 {
    if window_us == 0 {
        return 0;
    }
    let tenths = (u128::from(window_cpu_us) * 1_000) / u128::from(window_us);
    u32::try_from(tenths).unwrap_or(u32::MAX)
}

/// Computes an on-demand snapshot of per-subsystem and total kernel process CPU attribution.
pub fn snapshot() -> KernelCpuAttributionSnapshot {
    let scoped_us = read_scoped_counters_us();
    let proc_reading = read_proc_cpu();
    let now = Instant::now();

    let mut guard = SNAPSHOT_HISTORY
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut seen_tids = guard
        .as_ref()
        .map(|prev| prev.seen_tids.clone())
        .unwrap_or_default();
    let mut exited_bucket_us = guard
        .as_ref()
        .map(|prev| prev.exited_bucket_us)
        .unwrap_or([0; BUCKET_COUNT]);

    let mut live_tids = BTreeMap::new();
    for (tid, bucket, cpu_us) in proc_reading.dedicated_live_tids {
        let monotonic_us = seen_tids
            .get(&tid)
            .filter(|(prev_bucket, _)| *prev_bucket == bucket)
            .map_or(cpu_us, |(_, prev_us)| cpu_us.max(*prev_us));
        live_tids.insert(tid, (bucket, monotonic_us));
    }
    for (tid, (bucket, last_us)) in &seen_tids {
        if !live_tids.contains_key(tid) {
            exited_bucket_us[bucket.index()] =
                exited_bucket_us[bucket.index()].saturating_add(*last_us);
        }
    }
    seen_tids = live_tids;

    let mut bucket_us = exited_bucket_us;
    for &(bucket, cpu_us) in seen_tids.values() {
        bucket_us[bucket.index()] = bucket_us[bucket.index()].saturating_add(cpu_us);
    }

    let mut subsystem_us = [0u64; SUBSYSTEM_COUNT];
    subsystem_us[CpuSubsystem::ProviderRuns.index()] = scoped_us
        [CpuSubsystem::ProviderRuns.index()]
    .max(bucket_us[DedicatedThreadBucket::ProviderRunsInstrumented.index()])
    .saturating_add(bucket_us[DedicatedThreadBucket::ProviderRunsDisjoint.index()]);
    subsystem_us[CpuSubsystem::Mcp.index()] = scoped_us[CpuSubsystem::Mcp.index()]
        .saturating_add(bucket_us[DedicatedThreadBucket::McpDisjoint.index()]);
    subsystem_us[CpuSubsystem::History.index()] = scoped_us[CpuSubsystem::History.index()]
        .saturating_add(bucket_us[DedicatedThreadBucket::HistoryDisjoint.index()]);
    subsystem_us[CpuSubsystem::Relay.index()] = scoped_us[CpuSubsystem::Relay.index()]
        .saturating_add(bucket_us[DedicatedThreadBucket::RelayDisjoint.index()]);
    subsystem_us[CpuSubsystem::Pollers.index()] = scoped_us[CpuSubsystem::Pollers.index()]
        .saturating_add(bucket_us[DedicatedThreadBucket::PollersDisjoint.index()]);
    subsystem_us[CpuSubsystem::Durable.index()] = scoped_us[CpuSubsystem::Durable.index()]
        .max(bucket_us[DedicatedThreadBucket::DurableInstrumented.index()])
        .saturating_add(bucket_us[DedicatedThreadBucket::DurableDisjoint.index()]);

    let prev_totals = guard
        .as_ref()
        .map(|prev| (prev.total_cpu_us, prev.subsystem_us));
    let (total_cpu_us, subsystem_us, window_total_us, window_sub_us) = reconcile_totals_and_window(
        subsystem_us,
        scoped_us[CpuSubsystem::Other.index()],
        proc_reading.process_cpu_us,
        proc_reading.live_threads_cpu_us,
        prev_totals,
    );

    let (window_ms, cpu_percent_x10, subsystems) = if let Some(prev) = guard.as_ref() {
        let window_us =
            u64::try_from(now.duration_since(prev.sampled_at).as_micros()).unwrap_or(u64::MAX);
        let window_ms = window_us / 1_000;
        let cpu_percent_x10 = percent_x10(window_total_us, window_us);
        let subsystems = CpuSubsystem::ALL
            .iter()
            .map(|&subsystem| {
                let idx = subsystem.index();
                let cpu_us = subsystem_us[idx];
                let sub_delta = window_sub_us[idx];
                SubsystemCpuSnapshot {
                    name: subsystem.as_str().to_string(),
                    cpu_us,
                    cpu_ms: cpu_us / 1_000,
                    window_cpu_ms: sub_delta / 1_000,
                    cpu_percent_x10: percent_x10(sub_delta, window_us),
                }
            })
            .collect();
        (window_ms, cpu_percent_x10, subsystems)
    } else {
        let subsystems = CpuSubsystem::ALL
            .iter()
            .map(|&subsystem| {
                let cpu_us = subsystem_us[subsystem.index()];
                SubsystemCpuSnapshot {
                    name: subsystem.as_str().to_string(),
                    cpu_us,
                    cpu_ms: cpu_us / 1_000,
                    window_cpu_ms: 0,
                    cpu_percent_x10: 0,
                }
            })
            .collect();
        (0, 0, subsystems)
    };

    *guard = Some(SnapshotHistory {
        sampled_at: now,
        total_cpu_us,
        subsystem_us,
        seen_tids,
        exited_bucket_us,
    });

    KernelCpuAttributionSnapshot {
        cpu_percent_x10,
        window_ms,
        total_cpu_ms: total_cpu_us / 1_000,
        thread_count: proc_reading.thread_count,
        tokio_worker_threads: tokio_worker_threads(),
        subsystems,
    }
}

fn read_scoped_counters_us() -> [u64; SUBSYSTEM_COUNT] {
    let mut values = [0u64; SUBSYSTEM_COUNT];
    for (idx, counter) in SUBSYSTEM_CPU_US.iter().enumerate() {
        values[idx] = counter.load(Ordering::Relaxed);
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    fn burn_cpu_briefly() {
        let started = Instant::now();
        let mut acc = 1u64;
        while started.elapsed() < std::time::Duration::from_millis(5) {
            acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
            std::hint::black_box(acc);
        }
    }

    #[test]
    fn cpu_scope_records_real_subsystem_cpu_without_nested_double_counting() {
        let before = read_scoped_counters_us();
        {
            let _outer = CpuScope::enter(CpuSubsystem::Mcp);
            burn_cpu_briefly();
            {
                let _inner = CpuScope::enter(CpuSubsystem::History);
                burn_cpu_briefly();
            }
            burn_cpu_briefly();
        }
        let after = read_scoped_counters_us();
        let mcp_delta = after[CpuSubsystem::Mcp.index()] - before[CpuSubsystem::Mcp.index()];
        let history_delta =
            after[CpuSubsystem::History.index()] - before[CpuSubsystem::History.index()];
        assert!(
            mcp_delta > 0,
            "expected positive MCP CPU attribution delta, got {mcp_delta}"
        );
        assert!(
            history_delta > 0,
            "expected positive history CPU attribution delta, got {history_delta}"
        );
    }

    #[test]
    fn snapshot_reports_all_subsystems_and_window_deltas() {
        let first = snapshot();
        assert_eq!(first.subsystems.len(), SUBSYSTEM_COUNT);
        let names: Vec<&str> = first.subsystems.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "provider_runs",
                "mcp",
                "history",
                "relay",
                "pollers",
                "durable",
                "other",
            ]
        );
        assert!(first.thread_count >= 1);
        assert!(first.tokio_worker_threads >= 1);

        {
            let _guard = CpuScope::enter(CpuSubsystem::Relay);
            burn_cpu_briefly();
        }
        let second = snapshot();
        assert!(second.window_ms >= 1 || second.total_cpu_ms >= first.total_cpu_ms);
        let relay_before = first
            .subsystems
            .iter()
            .find(|s| s.name == "relay")
            .unwrap()
            .cpu_us;
        let relay_after = second
            .subsystems
            .iter()
            .find(|s| s.name == "relay")
            .unwrap()
            .cpu_us;
        assert!(
            relay_after > relay_before,
            "relay counter should advance after relay CpuScope work ({relay_before} -> {relay_after})"
        );
    }

    #[test]
    fn parse_proc_stat_handles_spaces_and_parentheses_in_comm() {
        let line = "12345 (worker (bg) 1) S 1 1 1 0 -1 4194304 10 0 0 0 42 18 0 0 20 0 4 0 100";
        let (comm, ticks) = parse_proc_stat_line(line).expect("proc stat should parse");
        assert_eq!(comm, "worker (bg) 1");
        assert_eq!(ticks, 60);
    }

    #[test]
    fn classify_thread_comm_maps_known_dedicated_kernel_threads() {
        assert_eq!(
            classify_thread_comm("chariox-durable"),
            Some(DedicatedThreadBucket::DurableInstrumented)
        );
        assert_eq!(
            classify_thread_comm("chariox-history"),
            Some(DedicatedThreadBucket::HistoryDisjoint)
        );
        assert_eq!(
            classify_thread_comm("chariox-sampler"),
            Some(DedicatedThreadBucket::PollersDisjoint)
        );
        assert_eq!(
            classify_thread_comm("chariox-process"),
            Some(DedicatedThreadBucket::PollersDisjoint)
        );
        assert_eq!(
            classify_thread_comm("chariox-relay-s"),
            Some(DedicatedThreadBucket::RelayDisjoint)
        );
        assert_eq!(classify_thread_comm("tokio-runtime-w"), None);
    }

    #[test]
    fn default_tokio_worker_threads_clamps_between_2_and_16() {
        let workers = default_tokio_worker_threads();
        assert!((2..=16).contains(&workers));
    }

    #[test]
    fn sleeping_scope_does_not_accrue_wall_time_as_cpu() {
        let before = read_scoped_counters_us()[CpuSubsystem::ProviderRuns.index()];
        {
            let _guard = CpuScope::enter(CpuSubsystem::ProviderRuns);
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        let after = read_scoped_counters_us()[CpuSubsystem::ProviderRuns.index()];
        let delta = after.saturating_sub(before);
        assert!(
            delta < 20_000,
            "sleeping scope must measure thread CPU time, not 60ms wall time (accrued {delta}us)"
        );
    }

    #[test]
    fn reclassified_inflight_cpu_does_not_inflate_total_or_window_cpu() {
        let history_idx = CpuSubsystem::History.index();
        let other_idx = CpuSubsystem::Other.index();

        // Snapshot 1: 100ms of OS process CPU happened while an instrumented history scope is
        // still in-flight (not yet flushed), so it appears under `other`.
        let (total1, sub1, win_total1, _) =
            reconcile_totals_and_window([0u64; SUBSYSTEM_COUNT], 0, 100_000, 100_000, None);
        assert_eq!(total1, 100_000);
        assert_eq!(sub1[history_idx], 0);
        assert_eq!(sub1[other_idx], 100_000);
        assert_eq!(win_total1, 0);

        // Snapshot 2: the in-flight history scope finishes and flushes its 100ms with zero
        // additional process CPU. Process total must stay 100ms (not double-counted to 200ms),
        // `other` drops to 0, and the zero-CPU window reports 0 window CPU.
        let mut raw2 = [0u64; SUBSYSTEM_COUNT];
        raw2[history_idx] = 100_000;
        let (total2, sub2, win_total2, win_sub2) =
            reconcile_totals_and_window(raw2, 0, 100_000, 100_000, Some((total1, sub1)));
        assert_eq!(total2, 100_000);
        assert_eq!(sub2[history_idx], 100_000);
        assert_eq!(sub2[other_idx], 0);
        assert_eq!(win_total2, 0);
        assert_eq!(win_sub2.iter().copied().sum::<u64>(), 0);

        // Snapshot 3: 40ms of new process CPU arrives (20ms history, 20ms unattributed).
        let mut raw3 = [0u64; SUBSYSTEM_COUNT];
        raw3[history_idx] = 120_000;
        let (total3, sub3, win_total3, win_sub3) =
            reconcile_totals_and_window(raw3, 0, 140_000, 140_000, Some((total2, sub2)));
        assert_eq!(total3, 140_000);
        assert_eq!(sub3[history_idx], 120_000);
        assert_eq!(sub3[other_idx], 20_000);
        assert_eq!(win_total3, 40_000);
        assert_eq!(win_sub3[history_idx], 20_000);
        assert_eq!(win_sub3[other_idx], 20_000);
    }
}
