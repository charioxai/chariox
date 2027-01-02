// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
#[cfg(not(target_os = "linux"))]
use crate::runtime::bounded_process::BoundedCommandExt as _;
use crate::runtime::kernel_access::process::{inspect, ProcessIdentity};
use std::collections::BTreeMap;

#[cfg(target_os = "linux")]
const IDLE_PROC_CACHE_TTL: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(all(test, target_os = "linux"))]
pub fn reset_idle_proc_cache_for_test() {
    proc_table::reset_idle_proc_cache_for_test();
}

#[cfg(all(test, target_os = "linux"))]
pub fn idle_stat_reads_for_test() -> usize {
    proc_table::idle_stat_reads_for_test()
}

#[cfg(all(test, target_os = "linux"))]
pub fn sample_cached_pids_for_test(
    pids: &[u32],
    max_age: std::time::Duration,
) -> Result<usize, SamplingError> {
    proc_table::current_cached(pids.iter().copied(), max_age).map(|rows| rows.len())
}

#[cfg(target_os = "linux")]
mod proc_table;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use proc_table::table_reads;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ProcessSample {
    pub process_id: String,
    pub pid: u32,
    pub command: String,
    pub resident_set_bytes: u64,
    /// CPU usage in thousandths of one core.
    pub cpu_millis: u64,
    /// Cumulative bytes read from and written to storage; null when unavailable.
    pub disk_io_bytes: Option<u64>,
    /// Bytes this process wrote to storage; null when unavailable.
    pub disk_written_bytes: Option<u64>,
    /// Bytes of deleted files it still holds open: they take space until it
    /// lets go. Counted only for a process that wrote a lot.
    pub deleted_open_bytes: u64,
    /// It kept running after the command that started it ended.
    pub outlived: bool,
    pub sampled_at_ms: u64,
    pub age_ms: u64,
}

/// A process still executing its program is unreadable for a moment (its
/// executable is missing), which looks like an exit. Ownership of a process
/// ends only after this many non-resource failures in a row that could not read it.
const UNREADABLE_SAMPLES: u8 = 8;

/// The processes a watch owns, as a hot reload hands them to the next program:
/// each with the start identity that keeps a recycled PID from being adopted.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Owned {
    root: u32,
    processes: Vec<OwnedProcess>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct OwnedProcess {
    process_id: String,
    identity: ProcessIdentity,
}

fn fresh_process_id() -> String {
    format!("process-{:032x}", rand::random::<u128>())
}

impl Owned {
    /// Adds processes the last sample did not list, such as a child its
    /// parent forked just before the sample and ended right after.
    pub fn including(&mut self, pids: impl IntoIterator<Item = u32>) {
        for pid in pids {
            if pid > 1 && !self.processes.iter().any(|owned| owned.identity.pid == pid) {
                if let Ok((identity, _)) = inspect(pid) {
                    self.processes.push(OwnedProcess {
                        process_id: fresh_process_id(),
                        identity,
                    });
                }
            }
        }
    }

    /// The owned processes that still run.
    pub fn alive(&self) -> impl Iterator<Item = u32> + '_ {
        self.processes
            .iter()
            .filter(|owned| same_process(owned.identity.pid, &owned.identity))
            .map(|owned| owned.identity.pid)
    }

    /// Whether the owned process `pid` still runs. A kernel short of descriptors
    /// for a moment says nothing of it: it is taken to run.
    pub fn runs(&self, pid: u32) -> bool {
        self.processes
            .iter()
            .find(|owned| owned.identity.pid == pid)
            .is_some_and(|owned| match inspect(pid) {
                Ok((current, _)) => same_birth(&current, &owned.identity),
                Err(error) => shortage(&error).is_some(),
            })
    }

    pub(super) fn contains_birth(&self, identity: &ProcessIdentity) -> bool {
        self.processes
            .iter()
            .any(|owned| same_birth(&owned.identity, identity))
    }

    /// Drops `pid` so a damaged handover can never target the kernel itself.
    pub fn without_pid(&mut self, pid: u32) {
        self.processes.retain(|owned| owned.identity.pid != pid);
    }
}
/// A child started this soon after its parent is part of its launcher
/// (process ages have one-second resolution).
const LAUNCH_WINDOW_MS: u64 = 3000;

pub struct ProcessTree {
    root: u32,
    owned: BTreeMap<u32, ProcessIdentity>,
    ids: BTreeMap<u32, String>,
    /// Parent of each owned process at the last sample.
    parents: BTreeMap<u32, u32>,
    /// Cumulative CPU time (ms) of each owned process at the last sample when known (Linux).
    cpu_time_ms: BTreeMap<u32, u64>,
    /// Failed reads so far of a root that is not owned yet.
    root_unread: Option<u8>,
    /// Consecutive failed reads of each owned process.
    unreadable: BTreeMap<u32, u8>,
    /// The root and the launcher chain that started with it (a wrapper
    /// running the provider's server): the harness. Commands are what it
    /// starts later.
    harness: std::collections::BTreeSet<u32>,
    /// The program the root runs: the root itself, or what the Bubblewrap
    /// sandbox at the root started (it only confines the program it starts).
    workload: u32,
    /// Shells the harness started that ran several jobs at once (a tool call
    /// that starts a holder and a grower), by birth: each job is a command of
    /// its own, so the newest growing one can wait without the shell's other
    /// jobs. A shell stays one while it lives, so a job whose siblings ended
    /// keeps its command, its wait and its stop.
    launchers: BTreeMap<u32, String>,
    #[cfg(target_os = "linux")]
    cgroup: Option<std::sync::Arc<super::cgroup::Domain>>,
    /// Without a cgroup: the environment entry the workload's processes
    /// inherit, however far they detach from it.
    #[cfg(unix)]
    marker: Option<Vec<u8>>,
    /// Processes already read without the marker, by the birth they had then.
    #[cfg(unix)]
    unmarked: BTreeMap<u32, String>,
    /// Since when the workload owned nothing, while it is still waited on.
    #[cfg(unix)]
    empty_since: Option<std::time::Instant>,
}

/// A job that is mid-exec cannot be told from a stranger yet; the workload
/// is over once nothing of it showed up for this long.
#[cfg(unix)]
const NOTHING_LEFT_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(unix)]
const MARKER_NAME: &str = "CHARIOX_RESOURCE_DOMAIN";

// Linux tells a workload's processes by its cgroup; only the watchdog tests mark them there.
#[cfg(all(
    unix,
    any(any(test, feature = "test-support"), not(target_os = "linux"))
))]
pub fn new_marker() -> String {
    format!("{:032x}", rand::random::<u128>())
}

#[cfg(unix)]
pub fn marker_entry(marker: &str) -> String {
    format!("{MARKER_NAME}={marker}")
}

impl ProcessTree {
    pub fn new(root: u32) -> Self {
        let mut tree = Self {
            root,
            owned: BTreeMap::new(),
            ids: BTreeMap::new(),
            parents: BTreeMap::new(),
            cpu_time_ms: BTreeMap::new(),
            root_unread: Some(0),
            unreadable: BTreeMap::new(),
            harness: std::collections::BTreeSet::from([root]),
            workload: root,
            launchers: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            cgroup: None,
            #[cfg(unix)]
            marker: None,
            #[cfg(unix)]
            unmarked: BTreeMap::new(),
            #[cfg(unix)]
            empty_since: None,
        };
        // A first read under resource pressure leaves identification for the next sample.
        let _ = tree.identify_root();
        tree
    }

    /// The root is identified at its first readable sample. Only a child of
    /// the kernel is adopted, and a root that never became readable is given up.
    fn identify_root(&mut self) -> Result<(), SamplingError> {
        let Some(failed) = self.root_unread else {
            return Ok(());
        };
        self.root_unread = match inspect(self.root) {
            Ok((identity, parent)) => {
                if parent == std::process::id() {
                    self.adopt(self.root, identity);
                }
                None
            }
            Err(error) => match shortage(&error) {
                Some(errno) => return Err(SamplingError::Short(errno)),
                None if failed < UNREADABLE_SAMPLES => Some(failed + 1),
                None => None,
            },
        };
        Ok(())
    }

    fn adopt(&mut self, pid: u32, identity: ProcessIdentity) {
        self.owned.insert(pid, identity);
        self.ids.insert(pid, fresh_process_id());
    }

    #[cfg(unix)]
    pub fn set_marker(&mut self, marker: &str) {
        self.marker = Some(marker_entry(marker).into_bytes());
    }

    /// The tree of a previous program's watch: only processes that are still
    /// the ones it owned, under the ids Health listed them by.
    pub fn restored(owned: Owned) -> Self {
        let mut tree = Self {
            root: owned.root,
            owned: BTreeMap::new(),
            ids: BTreeMap::new(),
            parents: BTreeMap::new(),
            cpu_time_ms: BTreeMap::new(),
            root_unread: None,
            unreadable: BTreeMap::new(),
            harness: std::collections::BTreeSet::from([owned.root]),
            workload: owned.root,
            launchers: BTreeMap::new(),
            #[cfg(target_os = "linux")]
            cgroup: None,
            #[cfg(unix)]
            marker: None,
            #[cfg(unix)]
            unmarked: BTreeMap::new(),
            #[cfg(unix)]
            empty_since: None,
        };
        for process in owned.processes {
            let pid = process.identity.pid;
            if same_process(pid, &process.identity) {
                tree.owned.insert(pid, process.identity);
                tree.ids.insert(pid, process.process_id);
            }
        }
        tree
    }

    pub fn owned(&self) -> Owned {
        Owned {
            root: self.root,
            processes: self
                .owned
                .iter()
                .filter_map(|(pid, identity)| {
                    Some(OwnedProcess {
                        process_id: self.ids.get(pid)?.clone(),
                        identity: identity.clone(),
                    })
                })
                .collect(),
        }
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    /// Any owned process, which tells whether the tree has anything left.
    pub fn alive_pid(&self) -> Option<u32> {
        self.owned.keys().next().copied()
    }

    #[cfg(target_os = "linux")]
    pub fn set_cgroup(&mut self, cgroup: std::sync::Arc<super::cgroup::Domain>) {
        self.cgroup = Some(cgroup);
    }

    pub fn sample(&mut self) -> Result<Vec<ProcessSample>, SamplingError> {
        self.sample_with_idle(false)
    }

    pub fn sample_idle(&mut self) -> Result<Vec<ProcessSample>, SamplingError> {
        self.sample_with_idle(true)
    }

    fn sample_with_idle(&mut self, idle: bool) -> Result<Vec<ProcessSample>, SamplingError> {
        #[cfg(target_os = "linux")]
        if self
            .cgroup
            .as_ref()
            .is_some_and(|group| group.path().starts_with("/sys/fs/cgroup"))
            && self.marker.is_none()
            && table_failure::injected(self.root).is_none()
        {
            // When every owned process is inside a real Linux cgroup v2, Linux
            // keeps every descendant in `cgroup.procs` (or a child cgroup walked
            // by `Domain::pids()`), so we can read only our own PIDs without
            // waking the global `/proc` table sampler (`chariox-sampler`).
            let cgroup_pids = self.refresh_owned()?;
            let cgroup_covers_tree = cgroup_pids.as_ref().is_some_and(|pids| {
                if self.owned.is_empty() {
                    pids.is_empty() && self.root_unread.is_none()
                } else {
                    self.owned.keys().all(|pid| pids.contains(pid))
                }
            });
            if cgroup_covers_tree {
                if !self.owned.is_empty() {
                    self.empty_since = None;
                }
                let rows = if idle {
                    proc_table::current_cached(self.ours(), IDLE_PROC_CACHE_TTL)?
                } else {
                    proc_table::current(self.ours())?
                };
                return Ok(self.finish_sample(&rows));
            }
            let table = process_rows(self.root)?;
            self.observe_table(&table);
            let rows = self.own_rows_with_idle(&table, idle)?;
            return Ok(self.finish_sample(&rows));
        }
        let table = process_rows(self.root)?;
        self.observe(&table)?;
        let rows = self.own_rows_with_idle(&table, idle)?;
        Ok(self.finish_sample(&rows))
    }

    /// Cumulative CPU time (ms) of `pid` at the last sample, when the host
    /// reports monotonic CPU ticks (Linux).
    pub fn cpu_time_ms(&self, pid: u32) -> Option<u64> {
        self.cpu_time_ms.get(&pid).copied()
    }

    fn finish_sample(&mut self, rows: &[Row]) -> Vec<ProcessSample> {
        self.parents = rows
            .iter()
            .filter(|row| self.owned.contains_key(&row.pid))
            .map(|row| (row.pid, row.parent))
            .collect();
        self.cpu_time_ms = rows
            .iter()
            .filter(|row| self.owned.contains_key(&row.pid))
            .filter_map(|row| row.cpu_time_ms.map(|ms| (row.pid, ms)))
            .collect();
        self.harness = std::collections::BTreeSet::from([self.root]);
        let mut current = rows.iter().find(|row| row.pid == self.root);
        while let Some(launcher) = current {
            let mut children = rows
                .iter()
                .filter(|row| row.parent == launcher.pid && self.owned.contains_key(&row.pid));
            // A launched server is a program; a shell, or what a shell starts
            // at once, is a command.
            current = match (children.next(), children.next()) {
                (Some(child), None)
                    if launcher.command != "opencode-pty"
                        && !shell(&launcher.command)
                        && !shell(&child.command)
                        && launcher.age_ms.abs_diff(child.age_ms) <= LAUNCH_WINDOW_MS =>
                {
                    self.harness.insert(child.pid);
                    Some(child)
                }
                _ => None,
            };
        }
        self.workload = self.root;
        while let Some(sandbox) = rows
            .iter()
            .find(|row| row.pid == self.workload && row.command == "bwrap")
        {
            let mut children = rows
                .iter()
                .filter(|row| row.parent == sandbox.pid && self.owned.contains_key(&row.pid));
            match (children.next(), children.next()) {
                (Some(program), None) => self.workload = program.pid,
                _ => break,
            }
        }
        self.launchers.retain(|pid, birth| {
            rows.iter()
                .any(|row| row.pid == *pid && row.birth == *birth)
        });
        // A shell whose jobs were commands in the previous program stays their
        // launcher whatever is left of them, so a job that waits is still found.
        // Those jobs are the authority: once the workload's root has ended, the
        // shell that survived it is no longer under the harness.
        let owned = &self.owned;
        let jobs = |shell: u32| {
            rows.iter()
                .filter(move |child| child.parent == shell && owned.contains_key(&child.pid))
        };
        for row in rows.iter().filter(|row| {
            self.owned.contains_key(&row.pid)
                && shell(&row.command)
                && !self.harness.contains(&row.pid)
                && (jobs(row.pid).any(|job| super::admission::handed_over(&owned[&job.pid]))
                    || (self.harness.contains(&row.parent) && jobs(row.pid).nth(1).is_some()))
        }) {
            self.launchers.insert(row.pid, row.birth.clone());
        }
        // Once the original root is gone, only previously observed descendants
        // can remain owned. Never adopt a replacement process with its PID.
        rows.iter()
            .filter(|row| self.owned.contains_key(&row.pid))
            .map(|row| {
                let io = super::admission::disk_io(row.pid);
                let written = io.map(|(_, written)| written);
                ProcessSample {
                    process_id: self.ids[&row.pid].clone(),
                    pid: row.pid,
                    command: row.command.clone(),
                    resident_set_bytes: row.rss,
                    cpu_millis: row.cpu,
                    disk_io_bytes: io.and_then(|(read, written)| read.checked_add(written)),
                    disk_written_bytes: written,
                    deleted_open_bytes: if written
                        .is_some_and(|w| w >= super::disk_use::LOOK_AT_WRITTEN)
                    {
                        super::disk_use::deleted_open_bytes(row.pid)
                    } else {
                        0
                    },
                    // Its parent is not part of the workload any more.
                    outlived: row.pid != self.root && !self.owned.contains_key(&row.parent),
                    age_ms: row.age_ms,
                    sampled_at_ms: row.sampled_at_ms,
                }
            })
            .collect()
    }

    /// The rows of the root and the processes this tree owns, read now: the
    /// shared table keeps what it first read of a process.
    #[cfg(target_os = "linux")]
    fn own_rows_with_idle(&self, _table: &[Row], idle: bool) -> Result<Vec<Row>, SamplingError> {
        if idle {
            proc_table::current_cached(self.ours(), IDLE_PROC_CACHE_TTL)
        } else {
            proc_table::current(self.ours())
        }
    }

    /// The rows of the root and the processes this tree owns.
    #[cfg(not(target_os = "linux"))]
    fn own_rows_with_idle(&self, table: &[Row], _idle: bool) -> Result<Vec<Row>, SamplingError> {
        let ours = self.ours().collect::<std::collections::BTreeSet<_>>();
        Ok(table
            .iter()
            .filter(|row| ours.contains(&row.pid))
            .cloned()
            .collect())
    }

    fn ours(&self) -> impl Iterator<Item = u32> + '_ {
        std::iter::once(self.root).chain(
            self.owned
                .keys()
                .copied()
                .filter(move |pid| *pid != self.root),
        )
    }

    fn refresh_owned(&mut self) -> Result<Option<std::collections::BTreeSet<u32>>, SamplingError> {
        self.identify_root()?;
        // A recorded start identity survives exec but never PID recycling.
        let unreadable = &mut self.unreadable;
        let mut short_errno = None;
        self.owned.retain(|pid, identity| match inspect(*pid) {
            Ok((current, _)) => {
                unreadable.remove(pid);
                same_birth(&current, identity)
            }
            Err(error) => match shortage(&error) {
                Some(errno) => {
                    short_errno = Some(errno);
                    true
                }
                None => {
                    let failed = unreadable.entry(*pid).or_default();
                    *failed += 1;
                    *failed <= UNREADABLE_SAMPLES
                }
            },
        });
        if let Some(errno) = short_errno {
            return Err(SamplingError::Short(errno));
        }
        self.unreadable
            .retain(|pid, _| self.owned.contains_key(pid));
        self.ids.retain(|pid, _| self.owned.contains_key(pid));
        #[cfg(target_os = "linux")]
        let mut cgroup_pids = None;
        #[cfg(not(target_os = "linux"))]
        let cgroup_pids = None;
        #[cfg(target_os = "linux")]
        if let Some(group) = self.cgroup.clone() {
            // A vanished cgroup cannot hold any process (Linux rejects `rmdir`
            // with EBUSY while populated). Treating `NotFound` as empty keeps
            // the monitor from racing to SIGKILL the wrapping shell before it
            // reports its own exit 125 admission failure.
            let pids = match group.pids() {
                Ok(pids) => pids,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => {
                    return Err(match shortage(&error) {
                        Some(errno) => SamplingError::Short(errno),
                        None => SamplingError::Unusable(format!(
                            "owned process cgroup membership unavailable: {error}"
                        )),
                    });
                }
            };
            let track_coverage = group.path().starts_with("/sys/fs/cgroup");
            let mut covered = if track_coverage {
                Some(std::collections::BTreeSet::new())
            } else {
                None
            };
            for pid in pids {
                if let Some(set) = covered.as_mut() {
                    set.insert(pid);
                }
                if pid > 1 && !self.owned.contains_key(&pid) && group.owns(pid) {
                    if let Ok((identity, _)) = inspect(pid) {
                        if group.owns(pid) && same_process(pid, &identity) {
                            self.adopt(pid, identity);
                        }
                    }
                }
            }
            cgroup_pids = covered;
        }
        Ok(cgroup_pids)
    }

    fn observe(&mut self, rows: &[Row]) -> Result<(), SamplingError> {
        let _ = self.refresh_owned()?;
        self.observe_table(rows);
        Ok(())
    }

    fn observe_table(&mut self, rows: &[Row]) {
        #[cfg(unix)]
        self.adopt_marked(rows);
        let mut changed = true;
        while changed {
            changed = false;
            for row in rows {
                if !self.owned.contains_key(&row.pid) && self.owned.contains_key(&row.parent) {
                    if let Ok((identity, parent)) = inspect(row.pid) {
                        if parent == row.parent {
                            self.adopt(row.pid, identity);
                            changed = true;
                        }
                    }
                }
            }
        }
        #[cfg(unix)]
        if !self.owned.is_empty() {
            self.empty_since = None;
        }
    }

    /// A job that detached (`setsid job &`) and lost its parent is no
    /// descendant any more. Without a cgroup it is still the workload's:
    /// it inherited the marker from the process that started it.
    #[cfg(unix)]
    fn adopt_marked(&mut self, rows: &[Row]) {
        self.adopt_marked_reading(rows, super::process_environment::read);
    }

    /// `adopt_marked` with the environment read by `environment`, so tests
    /// can answer for processes the host may not have.
    #[cfg(unix)]
    fn adopt_marked_reading(
        &mut self,
        rows: &[Row],
        environment: impl Fn(u32) -> std::io::Result<Vec<u8>>,
    ) {
        let Some(marker) = self.marker.clone() else {
            return;
        };
        let present = rows
            .iter()
            .map(|row| row.pid)
            .collect::<std::collections::BTreeSet<_>>();
        self.unmarked.retain(|pid, _| present.contains(pid));
        for row in rows {
            // Another birth at this PID is another process, even when no
            // sample saw the PID free in between.
            let known = self
                .unmarked
                .get(&row.pid)
                .is_some_and(|birth| *birth == row.birth);
            if known || self.owned.contains_key(&row.pid) {
                continue;
            }
            match environment(row.pid) {
                Ok(environment)
                    if environment
                        .split(|byte| *byte == 0)
                        .any(|entry| entry == marker) =>
                {
                    if let Ok((identity, _)) = inspect(row.pid) {
                        self.adopt(row.pid, identity);
                    }
                }
                // Empty while the process is mid-exec or a zombie: not an answer yet.
                Ok(environment) if environment.is_empty() => {}
                Ok(_) => {
                    self.unmarked.insert(row.pid, row.birth.clone());
                }
                // Another user's process never becomes readable, and a kernel
                // thread (or a process that is ending) has no environment.
                Err(error)
                    if error.kind() == std::io::ErrorKind::PermissionDenied
                        || error.raw_os_error() == Some(libc::ESRCH) =>
                {
                    self.unmarked.insert(row.pid, row.birth.clone());
                }
                // Exited, or not readable yet: ask again at the next sample.
                Err(_) => {}
            }
        }
    }

    /// Only successful process observations separated by the grace interval
    /// establish emptiness. Re-reading a retained table cannot end a watch.
    #[cfg(unix)]
    pub fn left_nothing_running(&mut self) -> bool {
        if self.marker.is_none() {
            return true;
        }
        let snapshot = match process_observation(self.root) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                self.empty_since = None;
                return false;
            }
        };
        if self.observe(&snapshot.rows).is_err() || !self.owned.is_empty() {
            self.empty_since = None;
            return false;
        }
        let since = self.empty_since.get_or_insert(snapshot.started_at);
        snapshot.started_at.saturating_duration_since(*since) >= NOTHING_LEFT_GRACE
    }

    /// Stops the target and everything it owns, as the process table reads now:
    /// the cached table can predate a fork. Membership is read again after each
    /// signal round, and the stop stays unresolved when a fresh read fails.
    pub fn stop(
        &mut self,
        process_id: Option<&str>,
        before_root_stop: impl FnOnce(),
        force_domain: impl FnOnce(),
    ) -> Result<Vec<String>, String> {
        let mut rows = fresh_rows(self.root)?;
        self.observe(&rows)?;
        let target = match process_id {
            None => self.root,
            Some(id) => self
                .ids
                .iter()
                .find(|(pid, value)| value.as_str() == id && self.owned.contains_key(pid))
                .map(|(pid, _)| *pid)
                .ok_or_else(|| {
                    "the process already ended or changed ownership; refresh Health".to_string()
                })?,
        };
        // Once the root ended, the whole tree is what it left running.
        if self.owned.is_empty() || (target != self.root && !self.owned.contains_key(&target)) {
            return Err("the process already ended; refresh Health".into());
        }
        let mut selected: std::collections::BTreeSet<u32> = if target == self.root {
            self.owned.keys().copied().collect()
        } else {
            std::collections::BTreeSet::from([target])
        };
        if target == self.root {
            before_root_stop();
        }
        let mut identities = BTreeMap::<u32, ProcessIdentity>::new();
        let mut force_domain = Some(force_domain);
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            if signal == libc::SIGKILL && target == self.root {
                if let Some(force_domain) = force_domain.take() {
                    force_domain();
                }
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            let mut signalled = std::collections::BTreeSet::new();
            loop {
                self.select_descendants(&rows, &mut selected);
                let fresh = self.signal_unsignalled(signal, &selected, &mut signalled);
                identities.extend(fresh);
                let running = identities.iter().any(|(pid, identity)| {
                    same_process(*pid, identity) || (*pid == self.root && !root_waitable(*pid))
                });
                // A member signalled this round may have forked before it
                // died; only a fresh read shows that child.
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
                rows = fresh_rows(self.root)?;
                self.observe(&rows)?;
                if !running {
                    let mut grown = selected.clone();
                    self.select_descendants(&rows, &mut grown);
                    if grown == selected {
                        break;
                    }
                }
            }
        }
        rows = fresh_rows(self.root)?;
        self.observe(&rows)?;
        self.select_descendants(&rows, &mut selected);
        let survivors = selected.iter().any(|pid| {
            self.owned
                .get(pid)
                .is_some_and(|identity| same_process(*pid, identity))
        }) || identities.iter().any(|(pid, identity)| {
            same_process(*pid, identity) || (*pid == self.root && !root_waitable(*pid))
        });
        if survivors {
            return Err(
                "some owned processes did not exit after TERM and KILL; refresh Health and retry"
                    .into(),
            );
        }
        Ok(selected
            .iter()
            .filter_map(|pid| self.ids.get(pid).cloned())
            .collect())
    }

    /// Adds every owned process whose parent is already selected.
    fn select_descendants(&self, rows: &[Row], selected: &mut std::collections::BTreeSet<u32>) {
        loop {
            let before = selected.len();
            for row in rows {
                if selected.contains(&row.parent) && self.owned.contains_key(&row.pid) {
                    selected.insert(row.pid);
                }
            }
            if selected.len() == before {
                break;
            }
        }
    }

    /// Signals each selected process once per phase, only while it is still the
    /// process this tree recorded. Returns the identities it signalled.
    fn signal_unsignalled(
        &self,
        signal: i32,
        selected: &std::collections::BTreeSet<u32>,
        signalled: &mut std::collections::BTreeSet<u32>,
    ) -> Vec<(u32, ProcessIdentity)> {
        let mut sent = Vec::new();
        for pid in selected {
            let Some(identity) = self.owned.get(pid) else {
                continue;
            };
            if !signalled.insert(*pid) {
                continue;
            }
            #[cfg(unix)]
            if *pid > 1 && *pid <= i32::MAX as u32 && same_process(*pid, identity) {
                let _ = unsafe { libc::kill(*pid as i32, signal) };
            }
            sent.push((*pid, identity.clone()));
        }
        sent
    }

    /// Resident memory and processes per command: the root's own process, and
    /// each subtree under it (after the root ended, each job it left running).
    pub fn commands(&self, samples: &[ProcessSample]) -> BTreeMap<u32, (u64, Vec<u32>)> {
        let mut commands = BTreeMap::<u32, (u64, Vec<u32>)>::new();
        for sample in samples {
            let command = commands.entry(self.top(sample.pid)).or_default();
            command.0 += sample.resident_set_bytes;
            command.1.push(sample.pid);
        }
        commands
    }

    pub(super) fn provider_commands(
        &self,
        calls: &super::tool_commands::Calls,
        samples: &[ProcessSample],
        found: &mut super::tool_commands::MatchedCommands,
    ) -> BTreeMap<u32, Vec<u32>> {
        found.refresh(
            calls,
            samples,
            super::tool_commands::Family {
                root: self.root,
                provider: self.workload,
                harness: &self.harness,
                parents: &self.parents,
                ids: &self.ids,
            },
        );
        for (&pid, command) in &mut found.roots {
            command.effective = self.effective(pid, samples);
        }
        found.groups(&self.parents)
    }

    /// The processes of each command the harness itself started, by its top process: a shell
    /// with all its jobs is one here, also where each job is a command of its own.
    pub fn whole_commands(&self, samples: &[ProcessSample]) -> BTreeMap<u32, Vec<u32>> {
        let mut commands = BTreeMap::<u32, Vec<u32>>::new();
        // OpenCode 2 keeps this launcher alive across commands. A busy sibling must
        // neither mask a waiting command nor be part of a decision to end it.
        let daemons: std::collections::BTreeSet<_> = samples
            .iter()
            .filter(|s| s.command == "opencode-pty")
            .map(|s| s.pid)
            .collect();
        for sample in samples {
            let top = self.top_through(sample.pid, Some(&daemons));
            if !self.harness.contains(&top) && !daemons.contains(&top) {
                commands.entry(top).or_default().push(sample.pid);
            }
        }
        commands
    }

    /// The command a process belongs to.
    fn top(&self, pid: u32) -> u32 {
        self.top_through(pid, None)
    }

    fn top_through(&self, pid: u32, daemons: Option<&std::collections::BTreeSet<u32>>) -> u32 {
        let mut top = pid;
        for _ in 0..self.parents.len() {
            match self.parents.get(&top) {
                Some(parent)
                    if !self.harness.contains(&top)
                        && !self.harness.contains(parent)
                        && daemons.map_or_else(
                            || !self.launchers.contains_key(parent),
                            |ids| !ids.contains(parent),
                        )
                        && self.owned.contains_key(parent) =>
                {
                    top = *parent
                }
                _ => break,
            }
        }
        top
    }

    /// The command of the process `process_id` names.
    pub fn command_of(&self, process_id: &str) -> Option<u32> {
        let pid = self
            .ids
            .iter()
            .find(|(pid, id)| id.as_str() == process_id && self.owned.contains_key(pid))
            .map(|(pid, _)| *pid)?;
        (!self.harness.contains(&pid)).then(|| self.top(pid))
    }

    /// What a command runs: past shells that only run one child (`sh -c`,
    /// a harness's tool shell) to that child. A launcher stays itself: its
    /// jobs are commands of their own, whoever is left.
    pub fn effective(&self, command: u32, samples: &[ProcessSample]) -> u32 {
        let mut pid = command;
        for _ in 0..8 {
            let shell = samples
                .iter()
                .find(|sample| sample.pid == pid)
                .is_some_and(|sample| shell(&sample.command))
                && !self.launchers.contains_key(&pid);
            let mut children = self.parents.iter().filter(|(_, parent)| **parent == pid);
            match (shell, children.next(), children.next()) {
                (true, Some((child, _)), None) => pid = *child,
                _ => break,
            }
        }
        pid
    }

    /// Holds (`SIGSTOP`) or continues (`SIGCONT`) one command and everything
    /// it started; only verified processes of this tree, never the root.
    #[cfg(unix)]
    pub fn signal(&self, command: u32, signal: libc::c_int) {
        if self.harness.contains(&command) {
            return;
        }
        // A promoted launcher has handed its jobs to their own admission entries.
        // Continuing its old pause must leave those jobs waiting independently.
        let selected = if self.launchers.contains_key(&command) {
            std::collections::BTreeSet::from([command])
        } else {
            self.subtree(command)
        };
        for pid in selected {
            if let Some(identity) = self.owned.get(&pid) {
                if pid > 1 && pid <= i32::MAX as u32 && same_process(pid, identity) {
                    let _ = unsafe { libc::kill(pid as i32, signal) };
                }
            }
        }
    }

    /// Holds or continues every verified process of the workload, its own
    /// included: a workload without a cgroup that memory exhaustion acts on.
    #[cfg(unix)]
    pub fn signal_workload(&self, signal: libc::c_int) {
        for (pid, identity) in &self.owned {
            if *pid > 1 && *pid <= i32::MAX as u32 && same_process(*pid, identity) {
                let _ = unsafe { libc::kill(*pid as i32, signal) };
            }
        }
    }

    fn subtree(&self, command: u32) -> std::collections::BTreeSet<u32> {
        let mut selected = std::collections::BTreeSet::from([command]);
        loop {
            let before = selected.len();
            for (pid, parent) in &self.parents {
                if selected.contains(parent) && self.owned.contains_key(pid) {
                    selected.insert(*pid);
                }
            }
            if selected.len() == before {
                break;
            }
        }
        selected
    }

    /// Ends one command and what it started at once: a runaway would keep
    /// growing through a grace period. Returns the ended process ids.
    pub fn kill(&self, command: u32) -> Vec<String> {
        if command == self.root {
            self.terminate();
            return self.ids.values().cloned().collect();
        }
        let selected = self.subtree(command);
        #[cfg(unix)]
        for pid in &selected {
            if let Some(identity) = self.owned.get(pid) {
                if *pid > 1 && *pid <= i32::MAX as u32 && same_process(*pid, identity) {
                    let _ = unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
                }
            }
        }
        selected
            .iter()
            .filter_map(|pid| self.ids.get(pid).cloned())
            .collect()
    }

    pub(super) fn contains_birth(&self, identity: &ProcessIdentity) -> bool {
        self.owned
            .get(&identity.pid)
            .is_some_and(|owned| same_birth(owned, identity))
    }

    pub(super) fn command_subtree(&self, command: u32) -> Vec<u32> {
        self.subtree(command).into_iter().collect()
    }

    pub fn is_root(&self, pid: u32) -> bool {
        pid == self.root || pid == self.workload
    }

    /// Part of the harness: never held or paused.
    pub fn in_harness(&self, pid: u32) -> bool {
        self.harness.contains(&pid)
    }

    pub fn terminate(&self) {
        #[cfg(unix)]
        for (pid, identity) in self
            .owned
            .iter()
            .filter(|(pid, _)| **pid != self.root)
            .chain(self.owned.get_key_value(&self.root))
        {
            if *pid > 1 && *pid <= i32::MAX as u32 && same_process(*pid, identity) {
                let _ = unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
            }
        }
    }
}

pub(super) fn shell(command: &str) -> bool {
    matches!(
        command
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_start_matches('-'),
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish"
    )
}

#[cfg(unix)]
fn root_waitable(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            libc::id_t::from(pid),
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == 0 {
        return unsafe { info.assume_init().si_pid() } != 0;
    }
    // A handed-over process may have another parent; its identity check still
    // decides whether it is alive. Waiting must never reap another owner's child.
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
}

#[cfg(not(unix))]
fn root_waitable(_: u32) -> bool {
    true
}

fn same_process(pid: u32, identity: &ProcessIdentity) -> bool {
    inspect(pid).is_ok_and(|(current, _)| same_birth(&current, identity))
}

// Linux start ticks and Darwin's unique process ID survive exec. Darwin's
// idversion and executable describe an exec image, so they are deliberately
// retained for kernel-access admission but excluded from resource ownership.
pub fn same_birth(current: &ProcessIdentity, identity: &ProcessIdentity) -> bool {
    current.pid == identity.pid && current.start == identity.start && current.uid == identity.uid
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn resource_ownership_survives_exec_without_accepting_pid_reuse() {
        let launched = ProcessIdentity {
            pid: 42,
            uid: 501,
            start: 123,
            version: 1,
            executable: "/bin/sh".into(),
        };
        let executed = ProcessIdentity {
            version: 2,
            executable: "/bin/sleep".into(),
            ..launched.clone()
        };
        assert!(
            same_birth(&executed, &launched),
            "Darwin exec changes idversion, not process birth"
        );
        assert!(!same_birth(
            &ProcessIdentity {
                start: 124,
                ..executed.clone()
            },
            &launched
        ));
        assert!(!same_birth(
            &ProcessIdentity {
                uid: 502,
                ..executed.clone()
            },
            &launched
        ));
        assert!(!same_birth(
            &ProcessIdentity {
                pid: 43,
                ..executed
            },
            &launched
        ));
    }
}
/// One process as the table read it. On Linux the sampler's table reads a
/// process once, so its resources there are those of its first read.
#[derive(Clone)]
pub struct Row {
    pid: u32,
    parent: u32,
    rss: u64,
    cpu: u64,
    /// Cumulative CPU time in milliseconds when available (Linux `/proc/pid/stat`).
    cpu_time_ms: Option<u64>,
    age_ms: u64,
    /// When the process started (clock ticks since boot on Linux, the time `ps`
    /// prints elsewhere): unlike the elapsed time it is the same at every sample
    /// of one process.
    birth: String,
    sampled_at_ms: u64,
    command: String,
}

/// Why the process table could not be read.
#[derive(Debug, Clone)]
pub enum SamplingError {
    /// The kernel lacks resources to read the process table, a process or a cgroup.
    /// This says nothing about the tree; the next tick may read it.
    Short(i32),
    /// A signal ended `ps` before it answered, as a restart of the kernel does
    /// to the children it leaves behind. The tree is as it was; the next tick
    /// may read it.
    #[cfg(not(target_os = "linux"))]
    Ended,
    /// The sampler has read no table since it started or resumed; the next
    /// tick may read it.
    Pending,
    /// `ps` did not answer within its deadline, as on a host whose CPUs are
    /// all busy. The tree is as it was; the next tick may read it.
    #[cfg(not(target_os = "linux"))]
    TimedOut,
    /// Nothing will change by trying again: /proc is not mounted, or `ps` is
    /// missing, refused or answers with columns the monitor cannot read.
    Unusable(String),
}
impl std::fmt::Display for SamplingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Short(errno) => write!(
                f,
                "process resource monitor cannot sample for now: {}",
                std::io::Error::from_raw_os_error(*errno)
            ),
            #[cfg(not(target_os = "linux"))]
            Self::Ended => f.write_str("process resource monitor's ps was ended by a signal"),
            Self::Pending => {
                f.write_str("process resource monitor has not read the process table yet")
            }
            #[cfg(not(target_os = "linux"))]
            Self::TimedOut => write!(
                f,
                "process resource monitor's ps timed out after {} s; the host is busy and the next sample retries",
                PS_DEADLINE.as_secs()
            ),
            Self::Unusable(message) => f.write_str(message),
        }
    }
}
impl From<SamplingError> for String {
    fn from(error: SamplingError) -> Self {
        error.to_string()
    }
}

/// A table read a test fails with `errno`: a shortage (or a missing `ps`
/// after an initial snapshot, which the real sampler retains) keeps the
/// watch running; any other failure is a table the watch cannot use.
fn injected_failure(errno: i32) -> SamplingError {
    let error = std::io::Error::from_raw_os_error(errno);
    match shortage(&error) {
        Some(errno) => SamplingError::Short(errno),
        #[cfg(unix)]
        None if errno == libc::ENOENT => SamplingError::Short(errno),
        None => SamplingError::Unusable(error.to_string()),
    }
}

/// Sampling can retry when the kernel gets descriptors, files or memory back.
fn shortage(error: &std::io::Error) -> Option<i32> {
    #[cfg(unix)]
    return error.raw_os_error().filter(|errno| {
        matches!(
            *errno,
            libc::EMFILE | libc::ENFILE | libc::EAGAIN | libc::ENOMEM
        )
    });
    #[cfg(not(unix))]
    {
        let _ = error;
        None
    }
}

// The sampler owns the table reads and publishes a new immutable table. Readers never wait
// for process creation, pipe I/O or a previous reader's refresh.
#[derive(Clone)]
struct RowObservation {
    rows: std::sync::Arc<Vec<Row>>,
    #[cfg(unix)]
    started_at: std::time::Instant,
}

/// Reading the process table reads every process, so the sampler reads only while
/// watches read it: it pauses this long after the last read.
const SAMPLER_IDLE: std::time::Duration = std::time::Duration::from_secs(1);
const SAMPLER_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

struct RowSnapshot {
    rows: Option<RowObservation>,
    error: Option<SamplingError>,
    last_read: std::time::Instant,
    paused: bool,
}

enum SamplerSignal {
    Resume,
    Stop,
}

struct Sampler {
    snapshot: std::sync::Arc<crate::runtime::checked_lock::CheckedMutex<RowSnapshot>>,
    signal: std::sync::mpsc::Sender<SamplerSignal>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    fn new(mut read: impl FnMut() -> Result<Vec<Row>, SamplingError> + Send + 'static) -> Self {
        let snapshot = std::sync::Arc::new(crate::runtime::checked_lock::CheckedMutex::new(
            "process_rows_snapshot",
            RowSnapshot {
                rows: None,
                error: None,
                last_read: std::time::Instant::now(),
                paused: false,
            },
        ));
        let published = std::sync::Arc::clone(&snapshot);
        let (signal, signals) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new().name("chariox-sampler".into()).spawn(move || {
            let mut failed = false;
            loop {
                // Start time prevents a slow pre-fork read from looking fresh
                // when it finally publishes after the parent has exited.
                #[cfg(unix)]
                let started_at = std::time::Instant::now();
                let result = read();
                let mut state = published.lock().unwrap_or_else(|e| e.into_inner());
                match result {
                    Ok(rows) => {
                        state.rows = Some(RowObservation {
                            rows: std::sync::Arc::new(rows),
                            #[cfg(unix)]
                            started_at,
                        });
                        state.error = None;
                        drop(state);
                        failed = false;
                    }
                    Err(error) => {
                        state.error = Some(error.clone());
                        drop(state);
                        if !failed {
                            crate::logging::warn_with_fields("process_resources.sampler", "process sample failed; retaining the last good snapshot", serde_json::json!({"operation": "ps", "error": error.to_string()}));
                            failed = true;
                        }
                    }
                }
                if !matches!(signals.recv_timeout(SAMPLER_INTERVAL), Ok(SamplerSignal::Resume) | Err(std::sync::mpsc::RecvTimeoutError::Timeout)) { break; }
                let mut state = published.lock().unwrap_or_else(|e| e.into_inner());
                if state.last_read.elapsed() < SAMPLER_IDLE {
                    continue;
                }
                // A paused table goes stale, so readers see none until the
                // first read after resuming.
                state.rows = None;
                state.error = None;
                state.paused = true;
                drop(state);
                if !matches!(signals.recv(), Ok(SamplerSignal::Resume)) { break; }
            }
        }).expect("process sampler thread must start");
        Self {
            snapshot,
            signal,
            worker: Some(worker),
        }
    }

    /// Marks the table as read now, and resumes a paused sampler.
    fn demand(&self) -> crate::runtime::checked_lock::CheckedMutexGuard<'_, RowSnapshot> {
        let mut state = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        state.last_read = std::time::Instant::now();
        if std::mem::take(&mut state.paused) {
            let _ = self.signal.send(SamplerSignal::Resume);
        }
        state
    }

    fn rows(&self) -> Result<std::sync::Arc<Vec<Row>>, SamplingError> {
        let state = self.demand();
        state
            .rows
            .as_ref()
            .map(|snapshot| snapshot.rows.clone())
            .ok_or_else(|| state.error.clone().unwrap_or(SamplingError::Pending))
    }

    #[cfg(unix)]
    fn successful_observation(&self) -> Result<RowObservation, SamplingError> {
        let state = self.demand();
        if let Some(error) = &state.error {
            return Err(error.clone());
        }
        state.rows.clone().ok_or(SamplingError::Pending)
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.signal.send(SamplerSignal::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn sampler() -> &'static Sampler {
    static SAMPLER: std::sync::OnceLock<Sampler> = std::sync::OnceLock::new();
    #[cfg(target_os = "linux")]
    return SAMPLER.get_or_init(|| {
        let mut table = proc_table::Table::default();
        Sampler::new(move || table.read())
    });
    #[cfg(not(target_os = "linux"))]
    SAMPLER.get_or_init(|| Sampler::new(read_process_rows))
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_SAMPLER: std::cell::RefCell<Option<Sampler>> = const { std::cell::RefCell::new(None) };
}

/// A process table read now, never the cached one.
fn fresh_rows(root: u32) -> Result<Vec<Row>, String> {
    if let Some(errno) = table_failure::injected(root) {
        return Err(format!(
            "the current processes could not be read ({}); the process may still be running, retry",
            std::io::Error::from_raw_os_error(errno)
        ));
    }
    read_process_rows().map_err(|error| {
        format!(
            "the current processes could not be read ({error}); the process may still be running, retry"
        )
    })
}

pub fn process_rows(root: u32) -> Result<std::sync::Arc<Vec<Row>>, SamplingError> {
    if let Some(errno) = table_failure::injected(root) {
        return Err(injected_failure(errno));
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(rows) = TEST_SAMPLER.with(|sampler| sampler.borrow().as_ref().map(Sampler::rows)) {
        return rows;
    }
    sampler().rows()
}

#[cfg(unix)]
fn process_observation(root: u32) -> Result<RowObservation, SamplingError> {
    if let Some(errno) = table_failure::injected(root) {
        return Err(SamplingError::Short(errno));
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(observation) = TEST_SAMPLER.with(|sampler| {
        sampler
            .borrow()
            .as_ref()
            .map(Sampler::successful_observation)
    }) {
        return observation;
    }
    sampler().successful_observation()
}

/// Submitter changes need current ancestry without waiting for the next table read.
pub fn live_groups(root: u32) -> Vec<u32> {
    super::terminal_groups::read(root).unwrap_or_else(|error| {
        crate::logging::error_with_fields(
            "process_resources.monitor",
            "the processes of a terminal could not be read when its submitter changed",
            serde_json::json!({"pid": root, "error": error.to_string()}),
        );
        Vec::new()
    })
}

/// Startup may wait once for the sampler, outside every registry/owner lock.
/// Ordinary launches and readers always keep their nonblocking snapshot path.
pub fn warm_up() -> Result<(), SamplingError> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match sampler().rows() {
            Ok(_) => return Ok(()),
            Err(SamplingError::Pending) if std::time::Instant::now() < deadline => {}
            Err(error) => return Err(error),
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub fn ensure_available(root: u32) -> std::io::Result<()> {
    if let Some(errno) = table_failure::injected(root) {
        return Err(std::io::Error::from_raw_os_error(errno));
    }
    // The first read waits for no tick of the watch.
    let _ = sampler().demand();
    #[cfg(not(target_os = "linux"))]
    super::validate_executable("ps", None, std::env::var_os("PATH").as_deref())?;
    Ok(())
}

/// A slower `ps` is retried at the next sample; the sampler keeps the last table.
#[cfg(not(target_os = "linux"))]
const PS_DEADLINE: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(not(target_os = "linux"))]
fn run_ps(deadline: std::time::Duration) -> std::io::Result<std::process::Output> {
    crate::process_spawn::command("ps")
        .env("LC_ALL", "C")
        .args(["-axo", "pid=,ppid=,rss=,pcpu=,etime=,lstart=,comm="])
        .output_with_deadline(deadline)
}

/// Makes reading the process table fail with an errno for the tree of one root process,
/// as a kernel at its descriptor limit does. Other trees, and the tests that
/// watch them, are unaffected.
#[cfg(not(any(test, feature = "test-support")))]
pub mod table_failure {
    pub fn injected(_root: u32) -> Option<i32> {
        None
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod table_failure {
    static ERRNO: std::sync::Mutex<std::collections::BTreeMap<u32, (i32, usize)>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());

    pub fn injected(root: u32) -> Option<i32> {
        let mut faults = ERRNO.lock().unwrap_or_else(|e| e.into_inner());
        let (errno, hits) = faults.get_mut(&root)?;
        *hits += 1;
        Some(*errno)
    }

    pub fn set(root: u32, errno: Option<i32>) {
        let mut faults = ERRNO.lock().unwrap_or_else(|e| e.into_inner());
        match errno {
            Some(errno) => faults.insert(root, (errno, 0)),
            None => faults.remove(&root),
        };
    }

    #[cfg(test)]
    pub fn hits(root: u32) -> usize {
        ERRNO
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&root)
            .map_or(0, |(_, hits)| *hits)
    }
}

/// Why `ps` did not answer: a signal ends it for now, an exit status means it
/// cannot give the columns.
#[cfg(not(target_os = "linux"))]
fn ps_refusal(status: std::process::ExitStatus) -> SamplingError {
    if status.code().is_none() {
        return SamplingError::Ended;
    }
    SamplingError::Unusable(
        "process resource monitor failed: ps must support pid, ppid, rss, pcpu, etime and comm"
            .into(),
    )
}

#[cfg(target_os = "linux")]
fn read_process_rows() -> Result<Vec<Row>, SamplingError> {
    proc_table::read()
}

#[cfg(not(target_os = "linux"))]
fn read_process_rows() -> Result<Vec<Row>, SamplingError> {
    read_process_rows_within(PS_DEADLINE)
}

#[cfg(not(target_os = "linux"))]
fn read_process_rows_within(deadline: std::time::Duration) -> Result<Vec<Row>, SamplingError> {
    let sampled_at_ms = crate::session::unix_epoch_ms();
    let output = run_ps(deadline).map_err(|error| match shortage(&error) {
        Some(errno) => SamplingError::Short(errno),
        None if error.kind() == std::io::ErrorKind::TimedOut => SamplingError::TimedOut,
        None => SamplingError::Unusable(format!(
            "process resource monitor cannot start ps: {error}; install ps and check the kernel PATH"
        )),
    })?;
    if !output.status.success() {
        return Err(ps_refusal(output.status));
    }
    let rows = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let rss = fields.next()?.parse::<u64>().ok()?.checked_mul(1024)?;
            let cpu = (fields.next()?.parse::<f64>().ok()? * 10.0) as u64;
            let age_ms = elapsed_ms(fields.next()?)?;
            // Weekday, month, day, time and year.
            let birth = fields.by_ref().take(5).collect::<Vec<_>>();
            if birth.len() < 5 {
                return None;
            }
            let birth = birth.join(" ");
            let command = fields.collect::<Vec<_>>().join(" ");
            Some(Row {
                pid,
                parent,
                rss,
                cpu,
                cpu_time_ms: None,
                age_ms,
                birth,
                sampled_at_ms,
                command,
            })
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Err(SamplingError::Unusable(
            "process resource monitor received an empty process table; check ps availability"
                .into(),
        ));
    }
    Ok(rows)
}

#[cfg(not(target_os = "linux"))]
fn elapsed_ms(text: &str) -> Option<u64> {
    let (days, clock) = text
        .split_once('-')
        .map_or(Some((0, text)), |(days, clock)| {
            Some((days.parse::<u64>().ok()?, clock))
        })?;
    let seconds = clock.split(':').try_fold(0u64, |total, part| {
        total
            .checked_mul(60)?
            .checked_add(part.parse::<u64>().ok()?)
    })?;
    days.checked_mul(86400)?
        .checked_add(seconds)?
        .checked_mul(1000)
}

#[cfg(all(test, unix))]
mod marker_cache_tests {
    use super::*;

    fn row(pid: u32, birth: &str) -> Row {
        Row {
            pid,
            parent: 1,
            rss: 0,
            cpu: 0,
            cpu_time_ms: None,
            age_ms: 0,
            birth: birth.into(),
            sampled_at_ms: 0,
            command: "sleep".into(),
        }
    }

    #[test]
    fn a_process_born_at_a_cached_pid_is_read_again() {
        let marker = new_marker();
        let mut job = std::process::Command::new("sleep")
            .arg("30")
            .env(MARKER_NAME, &marker)
            .spawn()
            .unwrap();
        let pid = job.id();
        let expected = marker_entry(&marker);
        let ready_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !super::super::process_environment::read(pid).is_ok_and(|env| {
            env.split(|byte| *byte == 0)
                .any(|entry| entry == expected.as_bytes())
        }) {
            assert!(
                std::time::Instant::now() < ready_deadline,
                "spawned sleep never exposed its environment"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mut tree = ProcessTree::new(std::process::id());
        // Stands for the unmarked process that held this PID first.
        tree.set_marker("another-workload");
        tree.adopt_marked(&[row(pid, "born-first")]);
        tree.set_marker(&marker);
        tree.adopt_marked(&[row(pid, "born-first")]);
        let kept_skipping = !tree.owned.contains_key(&pid);
        // The PID is reused with no sample in between that lacks it.
        tree.adopt_marked(&[row(pid, "born-second")]);
        let adopted = tree.owned.contains_key(&pid);
        let _ = job.kill();
        let _ = job.wait();
        assert!(kept_skipping, "a process already read was read again");
        assert!(adopted, "a marked process on a reused PID was skipped");
    }

    /// Linux answers ESRCH for the environment of its own threads (about 450
    /// on a busy host); asking again at every tick of every watch cost more
    /// CPU than the process table itself.
    /// The thread is answered for, not looked up: in a PID namespace the
    /// host's kernel threads are not listed and PID 2 is an ordinary process.
    #[test]
    fn a_kernel_thread_is_read_once() {
        let thread = row(2, "kernel-thread");
        let reads = std::cell::Cell::new(0);
        let kernel_thread = |_pid| {
            reads.set(reads.get() + 1);
            Err(std::io::Error::from_raw_os_error(libc::ESRCH))
        };
        let mut tree = ProcessTree::new(std::process::id());
        tree.set_marker(&new_marker());
        tree.adopt_marked_reading(std::slice::from_ref(&thread), kernel_thread);
        tree.adopt_marked_reading(std::slice::from_ref(&thread), kernel_thread);
        assert_eq!(
            reads.get(),
            1,
            "a kernel thread is read again at the next sample"
        );
        assert!(!tree.owned.contains_key(&2));
    }
}

#[cfg(all(test, unix))]
mod snapshot_stall_tests {
    use super::*;
    use crate::runtime::bounded_process::BoundedCommandExt as _;
    use std::time::{Duration, Instant};

    #[test]
    fn stale_pre_fork_snapshot_cannot_retire_a_detached_workload() {
        use crate::runtime::bounded_process::BoundedChildExt as _;
        use std::io::BufRead;
        use std::process::Stdio;
        let root = crate::test_support::TestWorktree::new("stale-detached-watch");
        let go = root.path().join("go");
        let marker = new_marker();
        let script = "import os,sys,time,subprocess; print('ready',flush=True)\nwhile not os.path.exists(sys.argv[1]): time.sleep(.01)\nchild=subprocess.Popen(['/bin/sleep','120'],start_new_session=True); print(child.pid,flush=True)";
        let mut parent = crate::process_spawn::command("python3")
            .args(["-c", script])
            .arg(&go)
            .env(MARKER_NAME, &marker)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = std::io::BufReader::new(parent.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "ready");
        let mut tree = ProcessTree::new(parent.id());
        tree.set_marker(&marker);
        let mut first = Some(read_process_rows().unwrap());
        let (release, resumed) = std::sync::mpsc::channel::<()>();
        let sampler = Sampler::new(move || {
            if let Some(rows) = first.take() {
                return Ok(rows);
            }
            let _ = resumed.recv_timeout(Duration::from_secs(5));
            Err(SamplingError::Short(libc::EAGAIN))
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while sampler.rows().is_err() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        TEST_SAMPLER.with(|slot| *slot.borrow_mut() = Some(sampler));
        std::fs::write(go, "go").unwrap();
        line.clear();
        output.read_line(&mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();
        let identity = inspect(child).unwrap().0;
        parent.bounded_wait().unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        let mut retired = false;
        while Instant::now() < until {
            tree.sample().unwrap();
            retired |= tree.left_nothing_running();
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(release);
        // Once refresh recovers, this same watch must discover the detached
        // child, then retire only after fresh observations of its real exit.
        TEST_SAMPLER.with(|slot| *slot.borrow_mut() = Some(Sampler::new(read_process_rows)));
        let until = Instant::now() + Duration::from_secs(5);
        let mut adopted = false;
        while Instant::now() < until {
            if tree.sample().is_ok() && tree.owned.contains_key(&child) {
                adopted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let alive = same_process(child, &identity);
        if child > 1 && child <= i32::MAX as u32 && alive {
            unsafe {
                libc::kill(child as i32, libc::SIGKILL);
            }
        }
        let until = Instant::now() + Duration::from_secs(5);
        let mut ended_after_exit = false;
        while Instant::now() < until {
            let _ = tree.sample();
            if tree.left_nothing_running() {
                ended_after_exit = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        TEST_SAMPLER.with(|slot| slot.borrow_mut().take());
        assert!(alive, "the detached marked workload must still be running");
        assert!(
            !retired,
            "stale observations retired a live detached workload"
        );
        assert!(adopted, "successful refresh must recover ownership");
        assert!(
            ended_after_exit,
            "fresh empty observations must retire the watch"
        );
    }

    #[test]
    fn stalled_ps_keeps_last_snapshot_readable_and_is_reaped() {
        crate::test_support::isolated_env_test!();
        let root = crate::test_support::TestWorktree::new("stuck-ps");
        let pid_file = root.path().join("ps.pid");
        let target = pid_file.clone();
        let mut calls = 0;
        let sampler = Sampler::new(move || {
            calls += 1;
            if calls == 1 {
                return Ok(vec![Row {
                    pid: 42,
                    parent: 2,
                    rss: 1,
                    cpu: 0,
                    cpu_time_ms: None,
                    age_ms: 1,
                    birth: "fixture".into(),
                    sampled_at_ms: 1,
                    command: "fixture".into(),
                }]);
            }
            if calls > 2 {
                return Err(SamplingError::Short(libc::EAGAIN));
            }
            let script = format!("import os,signal,time,pathlib; signal.signal(signal.SIGTERM,signal.SIG_IGN); pathlib.Path({:?}).write_text(str(os.getpid())); time.sleep(600)", target.to_string_lossy());
            let result = crate::process_spawn::command("python3")
                .args(["-c", &script])
                .output_with_deadline(Duration::from_millis(500));
            assert!(
                result.is_err(),
                "the table-read stand-in must hit its deadline"
            );
            Err(SamplingError::Short(libc::EAGAIN))
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !pid_file.exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
        let start = Instant::now();
        for _ in 0..100 {
            assert_eq!(sampler.rows().unwrap()[0].pid, 42);
        }
        assert!(start.elapsed() < Duration::from_millis(100));
        while sampler.snapshot.lock().unwrap().error.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let timed_out = sampler.snapshot.lock().unwrap().error.is_some();
        // Keep the fail-first form safe if the owner regresses to an unbounded wait.
        if !timed_out && pid > 1 && pid <= i32::MAX as u32 {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
        assert_eq!(sampler.rows().unwrap()[0].pid, 42);
        drop(sampler);
        assert!(!crate::runtime::process_health::process_running(pid));
        assert!(timed_out, "stalled ps did not hit its process deadline");
    }

    #[test]
    fn the_sampler_reads_no_process_table_while_nothing_reads_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let sampler = Sampler::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while sampler.rows().is_err() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(1500));
        let idle = reads.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(
            reads.load(Ordering::SeqCst),
            idle,
            "a sampler nothing reads runs no ps"
        );
        assert!(
            sampler.rows().is_err(),
            "a paused sampler's table is stale, so it hands out none"
        );
        while sampler.rows().is_err() {
            assert!(Instant::now() < deadline + Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            reads.load(Ordering::SeqCst) > idle,
            "the next read resumes sampling"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cgroup_covered_linux_tree_samples_without_waking_global_sampler() {
        use std::io::BufRead;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let prepared = super::super::PreparedDomain::new("cgroup-fast-sample")
            .expect("Linux test host should provide a delegated cgroup");
        let run = prepared.run().expect("Linux prepared domain owns a run");
        let group = Arc::clone(
            &prepared
                .record
                .as_ref()
                .expect("Linux prepared domain holds a cgroup record")
                .domain,
        );
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut shell = crate::process_spawn::spawn_command(command, &run).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(shell.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let child_pid: u32 = line.trim().parse().unwrap();

        let sampler_calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&sampler_calls);
        let sampler = Sampler::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            read_process_rows()
        });
        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while sampler.rows().is_err() {
            assert!(Instant::now() < ready_deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(SAMPLER_IDLE + SAMPLER_INTERVAL * 2);
        let baseline_calls = sampler_calls.load(Ordering::SeqCst);
        TEST_SAMPLER.with(|slot| *slot.borrow_mut() = Some(sampler));

        let mut tree = ProcessTree::new(shell.id());
        tree.set_cgroup(group);
        let samples = tree.sample();
        std::thread::sleep(Duration::from_millis(50));
        let calls_after = sampler_calls.load(Ordering::SeqCst);
        TEST_SAMPLER.with(|slot| slot.borrow_mut().take());

        let _ = run.end();
        let _ = shell.wait();

        let samples = samples.expect("cgroup-covered tree should sample cleanly");
        assert!(
            samples.iter().any(|sample| sample.pid == shell.id()),
            "root shell should be sampled: {samples:?}"
        );
        assert!(
            samples.iter().any(|sample| sample.pid == child_pid),
            "descendant sleep in the cgroup should be sampled: {samples:?}"
        );
        assert_eq!(
            calls_after, baseline_calls,
            "cgroup-covered Linux sampling must not wake the global process-table sampler"
        );
    }
}

#[cfg(all(test, unix))]
mod stop_tests {
    use super::*;
    use crate::runtime::bounded_process::BoundedChildExt as _;
    use std::io::{BufRead, Write};
    use std::time::{Duration, Instant};

    /// A shell that forks `sleep` only after it is told to, so a process table
    /// read before that cannot contain the child.
    fn spawn_forking_shell() -> (
        std::process::Child,
        std::process::ChildStdin,
        std::io::BufReader<std::process::ChildStdout>,
    ) {
        let mut shell = std::process::Command::new("/bin/sh")
            .args(["-c", "read go; sleep 300 & echo $!; wait"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let input = shell.stdin.take().unwrap();
        let output = std::io::BufReader::new(shell.stdout.take().unwrap());
        (shell, input, output)
    }

    fn fork_child(input: &mut std::process::ChildStdin, output: &mut impl BufRead) -> u32 {
        input.write_all(b"go\n").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        line.trim().parse().unwrap()
    }

    fn kill_if_still_there(pid: u32, identity: &ProcessIdentity) {
        if pid > 1 && pid <= i32::MAX as u32 && same_process(pid, identity) {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
    }

    #[test]
    fn stop_ends_a_child_forked_after_the_cached_table() {
        let (mut shell, mut input, mut output) = spawn_forking_shell();
        let mut tree = ProcessTree::new(shell.id());
        // The sampler's retained table predates the fork and stays that way.
        let stale = read_process_rows().unwrap();
        let mut stale = Some(stale);
        let sampler = Sampler::new(move || match stale.take() {
            Some(rows) => Ok(rows),
            None => Err(SamplingError::Short(libc::EAGAIN)),
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while sampler.rows().is_err() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        TEST_SAMPLER.with(|slot| *slot.borrow_mut() = Some(sampler));
        let child = fork_child(&mut input, &mut output);
        let identity = inspect(child).unwrap().0;
        assert!(
            !process_rows(shell.id())
                .unwrap()
                .iter()
                .any(|row| row.pid == child),
            "the cached table must not know the child"
        );
        let stopped = tree.stop(None, || {}, || {});
        let survived = same_process(child, &identity);
        kill_if_still_there(child, &identity);
        TEST_SAMPLER.with(|slot| slot.borrow_mut().take());
        let _ = shell.kill();
        let _ = shell.bounded_wait();
        assert!(stopped.is_ok(), "{stopped:?}");
        assert!(!survived, "Stop must end the child the cached table missed");
    }

    #[test]
    fn stop_stays_unresolved_when_the_current_processes_cannot_be_read() {
        let (mut shell, mut input, mut output) = spawn_forking_shell();
        let mut tree = ProcessTree::new(shell.id());
        let child = fork_child(&mut input, &mut output);
        let identity = inspect(child).unwrap().0;
        tree.observe(&read_process_rows().unwrap()).unwrap();
        table_failure::set(shell.id(), Some(libc::EMFILE));
        let stopped = tree.stop(None, || {}, || {});
        table_failure::set(shell.id(), None);
        let still_running = same_process(child, &identity) && shell.try_wait().unwrap().is_none();
        kill_if_still_there(child, &identity);
        let _ = shell.kill();
        let _ = shell.bounded_wait();
        let error = stopped.expect_err("an unobservable tree is not stopped");
        assert!(error.contains("may still be running"), "{error}");
        assert!(
            still_running,
            "nothing is signalled without a current table"
        );
    }
}

// Linux reads /proc; only the `ps` path has a deadline.
#[cfg(all(test, unix, not(target_os = "linux")))]
mod ps_deadline_tests {
    use super::*;

    // b3, 2026-11-18: ps outlived its deadline on a busy host and the monitor
    // told the owner to install ps, then treated the tree as unreadable.
    #[test]
    fn a_ps_that_outlives_its_deadline_is_a_retryable_timeout() {
        let Err(error) = read_process_rows_within(std::time::Duration::from_nanos(1)) else {
            panic!("no ps answers within a nanosecond");
        };
        let text = error.to_string();
        assert!(matches!(error, SamplingError::TimedOut), "{text}");
        assert!(text.contains("timed out"), "{text}");
        assert!(!text.contains("install"), "{text}");
    }
}
