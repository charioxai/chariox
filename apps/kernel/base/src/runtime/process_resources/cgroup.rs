//! Linux run cgroups. Every run is one cgroup under the kernel's own delegated
//! cgroup (`runtime::containment`), `runs/unit-<owner>/process-<run>`: its
//! children join it before they exec, so whatever they start, in any session,
//! is inside, and the run ends with one `cgroup.kill`. An owner's runs share
//! the unit's memory accounting; a run's own directory carries no memory files.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use super::record::Signal;
use super::OomKill;

/// `runs`: accounting and ownership for every workload of a pool.
pub struct Budget {
    path: PathBuf,
    /// Whether the memory controller reaches the units, so their memory is
    /// charged here rather than sampled process by process.
    memory: bool,
    units: Mutex<BTreeMap<String, Weak<Unit>>>,
}
/// Everything one owner started, however many times its provider restarted, is
/// one accounting unit, with a run per workload under it. A run only tells the
/// workloads apart; its memory is charged to the unit.
struct Unit {
    path: PathBuf,
    _budget: Arc<Budget>,
}
impl Drop for Unit {
    fn drop(&mut self) {
        remove_later(&self.path);
    }
}

/// Agent and terminal work yields the CPU to the kernel. Under contention the
/// kernel's own cgroup (default weight 100) gets ten times the share of all of
/// it together, so a busy host slows agents, never the kernel's relay link.
const WORKLOAD_CPU_WEIGHT: &str = "10\n";

/// How `runs/memory.max` is set on Linux when the memory controller is delegated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryLimit {
    /// Enforce the shared workload memory ceiling (when machine memory is known).
    Bounded(Option<u64>),
    /// `kernel.resource_protection.memory` is off: clear `runs/memory.max` to `"max"`.
    Unlimited,
}

impl Budget {
    /// The kernel's `runs`, its agent work held under `limit` (see
    /// `apply_memory_limit`); refused when the kernel has no cgroup of its own.
    pub fn create(limit: MemoryLimit) -> io::Result<Arc<Self>> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(parent) = delegated_parent() {
            let runs = parent.join(format!("chariox-{}/runs", std::process::id()));
            std::fs::create_dir_all(&runs)?;
            return Ok(Self::create_at(runs, limit));
        }
        Ok(Self::create_at(crate::runtime::containment::runs()?, limit))
    }

    fn create_at(path: PathBuf, limit: MemoryLimit) -> Arc<Self> {
        // Workload swap can keep physical headroom above the emergency margin
        // while allocations stall in reclaim. Keep it off.
        let memory = (|| -> io::Result<()> {
            std::fs::write(path.join("cgroup.subtree_control"), "+memory")?;
            std::fs::write(path.join("memory.swap.max"), "0")
        })()
        .is_ok();
        if memory {
            apply_memory_limit(&path, limit);
        } else {
            static NOTICE: std::sync::Once = std::sync::Once::new();
            NOTICE.call_once(|| {
                crate::logging::warn_with_fields(
                    "process_resources.cgroup",
                    "agent memory has no limit and is sampled per process; give the kernel's service Delegate=yes to charge it to cgroups and limit it",
                    serde_json::json!({"runs": path.display().to_string()}),
                )
            });
        }
        if let Some(parent) = path.parent() {
            weigh_cpu(parent, &path);
        }
        Arc::new(Self {
            path,
            memory,
            units: Mutex::default(),
        })
    }

    pub fn runs_path(&self) -> &Path {
        &self.path
    }

    pub fn has_memory_controller(&self) -> bool {
        self.memory
    }

    pub fn set_memory_limit(&self, limit: MemoryLimit) {
        if self.memory {
            apply_memory_limit(&self.path, limit);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether this budget's cgroup directory still exists on disk.
    pub fn exists(&self) -> bool {
        self.path.is_dir()
    }

    /// Memory the workloads hold that cannot be reclaimed without swap.
    pub fn used(&self) -> u64 {
        unreclaimable(&self.path).unwrap_or(0)
    }

    fn unit(self: &Arc<Self>, key: &str) -> io::Result<Arc<Unit>> {
        let mut units = self.units.lock().unwrap_or_else(|e| e.into_inner());
        units.retain(|_, unit| unit.strong_count() > 0);
        // A unit another hold on the same directory removed (a run this
        // program took over by its path and ended) is made again.
        if let Some(unit) = units
            .get(key)
            .and_then(Weak::upgrade)
            .filter(|unit| unit.path.is_dir())
        {
            return Ok(unit);
        }
        let path = self.path.join(format!("unit-{}", rand::random::<u128>()));
        std::fs::create_dir(&path)?;
        let unit = Arc::new(Unit {
            path,
            _budget: self.clone(),
        });
        units.insert(key.to_string(), Arc::downgrade(&unit));
        Ok(unit)
    }

    /// The unit a run of the previous program (hot reload) was started in:
    /// the owner's unit from here on, unless this program already made one.
    fn adopt_unit(self: &Arc<Self>, key: &str, path: &Path) -> Arc<Unit> {
        let mut units = self.units.lock().unwrap_or_else(|e| e.into_inner());
        units.retain(|_, unit| unit.strong_count() > 0);
        if let Some(unit) = units.get(key).and_then(Weak::upgrade) {
            if unit.path == path {
                return unit;
            }
            return Arc::new(Unit {
                path: path.to_path_buf(),
                _budget: self.clone(),
            });
        }
        let unit = Arc::new(Unit {
            path: path.to_path_buf(),
            _budget: self.clone(),
        });
        units.insert(key.to_string(), Arc::downgrade(&unit));
        unit
    }
}

/// Runs whose freeze a test keeps from completing, each with how many more
/// freezes fail.
#[cfg(any(test, feature = "test-support"))]
pub static UNFREEZABLE: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

/// Runs whose member reads a test fails, as a descriptor shortage would, each
/// with how many more reads fail.
#[cfg(any(test, feature = "test-support"))]
pub static UNREADABLE: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

/// Members whose kill a test withholds, as one asleep where no signal is
/// taken (uninterruptible I/O) stays after its kill, each with how many kills
/// of its run it outlived.
#[cfg(any(test, feature = "test-support"))]
pub static WITHHELD: Mutex<BTreeMap<u32, usize>> = Mutex::new(BTreeMap::new());

/// Members whose pin a test fails, as a descriptor shortage would, each with
/// how many more pins fail.
#[cfg(any(test, feature = "test-support"))]
pub static UNPINNABLE: Mutex<BTreeMap<u32, usize>> = Mutex::new(BTreeMap::new());

/// What a test runs between a member's check and its signal.
#[cfg(any(test, feature = "test-support"))]
pub type MemberHook = Box<dyn FnMut(u32)>;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs on this thread between a member's check and its signal.
    pub static AFTER_MEMBER_CHECK: std::cell::RefCell<Option<MemberHook>> =
        std::cell::RefCell::new(None);
}

/// Runs whose cgroup files a test fails to open, as a descriptor shortage
/// would, each with how many more opens fail.
#[cfg(any(test, feature = "test-support"))]
pub static UNOPENABLE: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

/// Whether a test fails this read of the run at `path` (`UNREADABLE`).
#[cfg(any(test, feature = "test-support"))]
fn read_fails_for_test(path: &Path) -> bool {
    fails_for_test(&UNREADABLE, path)
}

/// Whether `failing` fails this use of the run at `path`, once more.
#[cfg(any(test, feature = "test-support"))]
fn fails_for_test(failing: &Mutex<BTreeMap<PathBuf, usize>>, path: &Path) -> bool {
    failing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(path)
        .filter(|failing| **failing > 0)
        .map(|failing| *failing -= 1)
        .is_some()
}

/// One run's cgroup. Dropping it ends what still runs there.
pub struct Domain {
    path: PathBuf,
    unit: Arc<Unit>,
    /// Opened once per run: each child writes "0" here between fork and exec.
    procs: OwnedFd,
    /// Opened with it: ending the run needs no free descriptor.
    kill: OwnedFd,
    memory: bool,
}
impl Domain {
    pub fn create(budget: &Arc<Budget>, unit_key: &str) -> io::Result<Self> {
        // If an external cleaner removed the cached unit directory between
        // lookup and `create_dir`, replace the unit once instead of failing.
        let mut last_error = None;
        for _ in 0..2 {
            let unit = budget.unit(unit_key)?;
            let path = unit
                .path
                .join(format!("process-{}", rand::random::<u128>()));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(any(test, feature = "test-support"))]
                    if !path.starts_with("/sys/fs/cgroup") && !path.join("cgroup.procs").exists() {
                        let _ = std::fs::File::create(path.join("cgroup.procs"));
                        let _ = std::fs::File::create(path.join("cgroup.kill"));
                    }
                    return Self::open(path, unit, budget.memory);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    last_error = Some(error);
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| io::Error::from(io::ErrorKind::NotFound)))
    }

    /// The run `previous` that the previous kernel program started (hot
    /// reload): this program owns it from here, by its path, so it can stop
    /// it. The PID survives the reload and with it `runs`: only a run there is
    /// taken (none otherwise). An error while its cgroup cannot be opened
    /// (short of descriptors): it may still hold processes.
    pub fn adopt(
        budget: &Arc<Budget>,
        unit_key: &str,
        previous: &Path,
    ) -> Option<io::Result<Self>> {
        let unit = previous.parent()?;
        let named = |path: &Path, prefix: &str| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
        };
        if !(unit.parent() == Some(budget.path.as_path())
            && named(previous, "process-")
            && named(unit, "unit-"))
        {
            return None;
        }
        let unit = budget.adopt_unit(unit_key, unit);
        Some(Self::open(previous.to_path_buf(), unit, budget.memory))
    }

    /// The run `previous` that an earlier life of this kernel started, as its
    /// own record names it. A restart gives the kernel another PID and with
    /// it another cgroup beside the earlier one's, in the cgroup both were
    /// started in: only a run at `chariox-<pid>/runs/unit-*/process-*` there
    /// is taken, so that it can be ended.
    pub fn adopt_earlier_life(budget: &Arc<Budget>, previous: &Path) -> Option<Self> {
        use std::path::Component;
        let unit = previous.parent()?;
        let runs = unit.parent()?;
        let root = runs.parent()?;
        let start = budget.path.parent()?.parent()?;
        let named = |path: &Path, prefix: &str| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(prefix))
                .is_some_and(|rest| !rest.is_empty())
        };
        let a_kernel = root
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("chariox-"))
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()));
        // Row 209: managed kernels launch in sibling `<unit>/kernel-<bootstrap_pid>-<seq>`
        // cgroups so each launch starts outside `supervisor/`. Accept an earlier life's run
        // either under the exact same `start` cgroup or under a sibling `kernel-<digits>-<digits>`
        // sharing the same `<unit>` parent.
        let is_managed_launch = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("kernel-"))
                .and_then(|rest| rest.split_once('-'))
                .is_some_and(|(pid, seq)| {
                    !pid.is_empty()
                        && !seq.is_empty()
                        && pid.bytes().all(|byte| byte.is_ascii_digit())
                        && seq.bytes().all(|byte| byte.is_ascii_digit())
                })
        };
        let same_launch_scope = root.parent() == Some(start)
            || (is_managed_launch(start)
                && root.parent().is_some_and(|previous_launch| {
                    is_managed_launch(previous_launch)
                        && previous_launch.parent().is_some()
                        && previous_launch.parent() == start.parent()
                }));
        if !(previous
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            && same_launch_scope
            && a_kernel
            && runs.file_name() == Some("runs".as_ref())
            && named(unit, "unit-")
            && named(previous, "process-"))
        {
            return None;
        }
        // Not the owner's unit: this life's runs of that owner start in its own.
        let unit = Arc::new(Unit {
            path: unit.to_path_buf(),
            _budget: budget.clone(),
        });
        Self::open(previous.to_path_buf(), unit, budget.memory).ok()
    }

    fn open(path: PathBuf, unit: Arc<Unit>, memory: bool) -> io::Result<Self> {
        let open = |name: &str| -> io::Result<OwnedFd> {
            #[cfg(any(test, feature = "test-support"))]
            if fails_for_test(&UNOPENABLE, &path) {
                return Err(io::Error::from_raw_os_error(libc::EMFILE));
            }
            Ok(std::fs::OpenOptions::new()
                .write(true)
                .open(path.join(name))?
                .into())
        };
        let (procs, kill) =
            match open("cgroup.procs").and_then(|procs| Ok((procs, open("cgroup.kill")?))) {
                Ok(descriptors) => descriptors,
                Err(error) => {
                    let _ = std::fs::remove_dir(&path);
                    return Err(error);
                }
            };
        Ok(Self {
            path,
            unit,
            procs,
            kill,
            memory,
        })
    }

    /// Written "0" by a child between fork and exec, it moves the child here.
    pub fn join_fd(&self) -> RawFd {
        self.procs.as_raw_fd()
    }

    /// Every process of the run, including those in cgroups below it (a kernel
    /// an agent started keeps its own runs there). A read that fails (short
    /// of descriptors) is an error, never fewer members: only a cgroup that
    /// is gone, which the host removes only once empty, holds none.
    pub fn pids(&self) -> io::Result<Vec<u32>> {
        #[cfg(any(test, feature = "test-support"))]
        if read_fails_for_test(&self.path) {
            return Err(io::Error::from_raw_os_error(libc::EMFILE));
        }
        let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
        let mut pids = Vec::new();
        let mut below = vec![self.path.clone()];
        while let Some(directory) = below.pop() {
            match std::fs::read_to_string(directory.join("cgroup.procs")) {
                Ok(procs) => pids.extend(parse_members(&procs)),
                Err(error) if gone(&error) => continue,
                Err(error) => return Err(error),
            }
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if gone(&error) => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    below.push(entry.path());
                }
            }
        }
        Ok(pids)
    }

    pub fn owns(&self, pid: u32) -> bool {
        let Some(expected) = self
            .path
            .strip_prefix("/sys/fs/cgroup")
            .ok()
            .map(|path| Path::new("/").join(path))
        else {
            return false;
        };
        std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|text| {
            text.lines().any(|line| {
                line.strip_prefix("0::")
                    .is_some_and(|path| Path::new(path).starts_with(&expected))
            })
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// What the owner's unit holds, for its owner-set cap.
    pub fn unit_charged(&self) -> Option<u64> {
        unreclaimable(&self.unit.path)
    }

    /// Whether the run's memory is charged to its unit's cgroup.
    pub fn accounts_memory(&self) -> bool {
        self.memory
    }

    pub fn terminate(&self) {
        // A member asleep where no signal is taken stays, whether or not a
        // test lets the run's members be read.
        #[cfg(any(test, feature = "test-support"))]
        if std::fs::read_to_string(self.path.join("cgroup.procs")).is_ok_and(|procs| {
            let mut withheld = WITHHELD.lock().unwrap_or_else(|e| e.into_inner());
            parse_members(&procs)
                .iter()
                .filter_map(|pid| withheld.get_mut(pid).map(|kills| *kills += 1))
                .count()
                > 0
        }) {
            return;
        }
        // SAFETY: a descriptor this run holds and a one-byte buffer.
        unsafe { libc::write(self.kill.as_raw_fd(), b"1".as_ptr().cast(), 1) };
    }

    /// Holds or continues every process of the domain at once; whether the
    /// host took it.
    pub fn freeze(&self, freeze: bool) -> bool {
        std::fs::write(
            self.path.join("cgroup.freeze"),
            if freeze { "1" } else { "0" },
        )
        .is_ok()
    }

    /// Chooses `leader` and everything it started that still descends from
    /// it, in any session or group, and kills them; the rest of the run
    /// (jobs whose parent already left, detached on purpose) stays. The run
    /// is frozen while its members are read, so none forks or exits and no
    /// PID read is reused before its signal. None, with nothing signalled,
    /// when the freeze does not complete.
    pub fn select_tree_of(&self, leader: u32) -> Option<BTreeSet<(u32, u64)>> {
        let requested = self.freeze(true);
        if !(requested && self.wait_frozen()) {
            // The request never stays behind to hold the jobs the run keeps.
            if requested {
                self.freeze(false);
            }
            return None;
        }
        let selection = self.read_tree_of(leader).map(|selection| {
            selection
                .into_iter()
                .filter(|(pid, start)| signal_member(*pid, *start, libc::SIGKILL) != Signal::Gone)
                .collect()
        });
        self.freeze(false);
        // A read that failed may have missed a member: nothing is chosen or
        // signalled, and the next tick chooses again.
        selection.ok()
    }

    /// `leader` and the members still descending from it, each with its
    /// start, read from the frozen run.
    fn read_tree_of(&self, leader: u32) -> io::Result<BTreeSet<(u32, u64)>> {
        let members = self.pids()?;
        let mut parents = BTreeMap::new();
        for pid in &members {
            if let Some(parent) = parent_of(*pid)? {
                parents.insert(*pid, parent);
            }
        }
        let mut tree = BTreeSet::from([leader]);
        loop {
            let before = tree.len();
            for (pid, parent) in &parents {
                if tree.contains(parent) {
                    tree.insert(*pid);
                }
            }
            if tree.len() == before {
                break;
            }
        }
        let mut selection = BTreeSet::new();
        for pid in tree
            .into_iter()
            .filter(|pid| *pid > 1 && members.contains(pid))
        {
            if let Some(start) = start_of(pid)? {
                selection.insert((pid, start));
            }
        }
        Ok(selection)
    }

    /// The chosen members not yet confirmed gone, each signalled again
    /// (`signal_member`). A member leaves only once a read confirms it is
    /// gone, left the run or another process has its PID; one that could not
    /// be pinned or read stays. A failed read of the run's members leaves
    /// membership unknown, never every member gone.
    pub fn still_present(&self, selection: &BTreeSet<(u32, u64)>) -> BTreeSet<(u32, u64)> {
        let members = self.pids().ok();
        selection
            .iter()
            .filter(|(pid, start)| {
                members.as_ref().is_none_or(|members| members.contains(pid))
                    && signal_member(*pid, *start, libc::SIGKILL) != Signal::Gone
            })
            .copied()
            .collect()
    }

    fn wait_frozen(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(failing) = UNFREEZABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&self.path)
            .filter(|failing| **failing > 0)
        {
            *failing -= 1;
            return false;
        }
        // Bounded: a freeze that takes longer is withdrawn and asked again
        // on the caller's next tick.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        loop {
            let frozen = std::fs::read_to_string(self.path.join("cgroup.events"))
                .is_ok_and(|text| text.lines().any(|line| line == "frozen 1"));
            if frozen || std::time::Instant::now() >= deadline {
                return frozen;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
impl Drop for Domain {
    /// Kills what still runs and never waits: a cgroup still emptying is
    /// removed by a later run's start or drop.
    fn drop(&mut self) {
        self.freeze(true);
        self.terminate();
        remove_later(&self.path);
    }
}

/// Run and unit cgroups killed but not yet empty, removed once they are.
static LEFT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Removes `path` now if it is empty, else keeps it, once, for a later
/// attempt; retries the cgroups left earlier, deepest first.
fn remove_later(path: &Path) {
    let mut left = LEFT.lock().unwrap_or_else(|e| e.into_inner());
    // A run that stays populated is taken and dropped again on every read
    // of the record that names it.
    if !left.iter().any(|left| left == path) {
        left.push(path.to_path_buf());
    }
    left.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    left.retain(|path| {
        remove_empty(path);
        path.exists()
    });
}

/// How often `path` waits for a later removal.
#[cfg(any(test, feature = "test-support"))]
pub fn removals_pending(path: &Path) -> usize {
    LEFT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|left| *left == path)
        .count()
}

/// A cgroup that cannot be read (short of descriptors) may still hold processes.
pub fn populated(path: &Path) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if read_fails_for_test(path) {
        return true;
    }
    match std::fs::read_to_string(path.join("cgroup.events")) {
        Ok(text) => text.lines().any(|line| line == "populated 1"),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// The one way a run's chosen member is signalled: `signal` reaches `pid`
/// only while it is the process that started at `start`. The process is
/// pinned first (pidfd), its start read after, and the signal goes through
/// the pin, so a PID that names another process by the time of the signal
/// is never signalled. Gone once a read confirms it exited or its PID names
/// another process; Unknown when it could not be pinned, read or signalled.
pub fn signal_member(pid: u32, start: u64, signal: libc::c_int) -> Signal {
    use std::os::fd::FromRawFd;
    let Some(target) = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 1) else {
        // Never a member: no process of a run has it.
        return Signal::Gone;
    };
    #[cfg(any(test, feature = "test-support"))]
    if let Some(failing) = UNPINNABLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(&pid)
        .filter(|failing| **failing > 0)
    {
        *failing -= 1;
        return Signal::Unknown;
    }
    // SAFETY: pidfd_open takes a PID and flags and returns a new descriptor.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, target, 0) };
    if raw < 0 {
        return match io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => Signal::Gone,
            _ => Signal::Unknown,
        };
    }
    // SAFETY: a descriptor pidfd_open just returned, owned here alone.
    let pin = unsafe { OwnedFd::from_raw_fd(raw as RawFd) };
    match start_of(pid) {
        Ok(Some(found)) if found == start => {}
        Ok(_) => return Signal::Gone,
        Err(_) => return Signal::Unknown,
    }
    #[cfg(any(test, feature = "test-support"))]
    {
        AFTER_MEMBER_CHECK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook(pid);
            }
        });
        if WITHHELD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&pid)
        {
            return Signal::Signalled;
        }
    }
    // SAFETY: the pinned process, a null siginfo and no flags.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pin.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if sent == 0 {
        return Signal::Signalled;
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Signal::Gone,
        _ => Signal::Unknown,
    }
}

/// The parent of a run's member, from its own stat line; None once it is
/// gone.
fn parent_of(pid: u32) -> io::Result<Option<u32>> {
    stat_field(pid, 1)
}

/// When a process started (clock ticks since boot): with its PID, which
/// process it is. None once it is gone.
fn start_of(pid: u32) -> io::Result<Option<u64>> {
    stat_field(pid, 19)
}

/// Field `index` after the command name of a process's stat line; None once
/// the process is gone, an error when it could not be read. The name is any
/// bytes the process chose (not always UTF-8, and may hold ") "): only the
/// ASCII fields after its last ')' are decoded.
fn stat_field<T: std::str::FromStr>(pid: u32, index: usize) -> io::Result<Option<T>> {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    stat.iter()
        .rposition(|byte| *byte == b')')
        .and_then(|end| std::str::from_utf8(&stat[end + 1..]).ok())
        .and_then(|rest| rest.split_whitespace().nth(index)?.parse().ok())
        .map(Some)
        .ok_or_else(|| io::Error::other("unreadable process stat"))
}

fn parse_members(procs: &str) -> Vec<u32> {
    procs.lines().filter_map(|line| line.parse().ok()).collect()
}

/// OOM kills the memory controller counted for the owner's unit. A command's
/// own directory carries no memory files, so every kill of its processes is
/// charged to the unit above it, whichever ancestor's limit fired.
pub fn oom_kills(command: &Path) -> u64 {
    command
        .parent()
        .and_then(|unit| std::fs::read_to_string(unit.join("memory.events")).ok())
        .and_then(|events| {
            events
                .lines()
                .find_map(|line| line.strip_prefix("oom_kill ")?.trim().parse().ok())
        })
        .unwrap_or(0)
}

/// What the controller killed in the unit of `command` since it counted
/// `baseline` kills, and the limit that bound it.
pub fn oom_kill(command: &Path, baseline: u64) -> Option<OomKill> {
    let kills = oom_kills(command)
        .checked_sub(baseline)
        .filter(|n| *n > 0)?;
    let unit = command.parent()?;
    let read = |dir: &Path, file: &str| {
        std::fs::read_to_string(dir.join(file))
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
    };
    let limit = unit
        .ancestors()
        .take_while(|dir| in_hierarchy(dir))
        .filter_map(|dir| read(dir, "memory.max"))
        .min();
    let bytes = limit.or_else(|| read(unit, "memory.peak")).unwrap_or(0);
    Some(OomKill { kills, bytes })
}

/// Whether `dir` is in the cgroup hierarchy; a test's delegated parent
/// stands in for it.
fn in_hierarchy(dir: &Path) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(parent) = TEST_PARENT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
    {
        if dir.starts_with(parent) {
            return true;
        }
    }
    dir.starts_with("/sys/fs/cgroup")
}

/// What runs in a process domain right now; none when it is gone.
pub fn members(path: &Path) -> Vec<u32> {
    std::fs::read_to_string(path.join("cgroup.procs"))
        .map(|procs| parse_members(&procs))
        .unwrap_or_default()
}

/// Returns `unit` only when `previous` is a process cgroup created under this
/// kernel PID's own `chariox-<pid>/runs/` before a hot reload.
fn own_handed_over_unit(previous: &Path) -> Option<&Path> {
    if !previous
        .components()
        .all(|component| !matches!(component, std::path::Component::ParentDir))
    {
        return None;
    }
    let unit = previous.parent()?;
    let runs = unit.parent()?;
    let root = runs.parent()?;
    let named = |path: &Path, prefix: &str| {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
    };
    (previous.starts_with("/sys/fs/cgroup")
        && named(previous, "process-")
        && named(unit, "unit-")
        && runs.file_name() == Some(std::ffi::OsStr::new("runs"))
        && root.file_name()
            == Some(std::ffi::OsStr::new(&format!(
                "chariox-{}",
                std::process::id()
            ))))
    .then_some(unit)
}

/// Live members of a previous program's cgroup, ignoring any path outside this
/// kernel PID's own handed-over runs directory.
pub fn handed_over_members(previous: &Path) -> Vec<u32> {
    if own_handed_over_unit(previous).is_none() {
        return Vec::new();
    }
    members(previous)
        .into_iter()
        .filter(|pid| *pid > 1 && *pid != std::process::id())
        .collect()
}

/// Ends every process in a previous program's cgroup and removes its empty
/// directories, after confirming the path belongs to this kernel PID.
pub fn discard_handed_over(previous: &Path) {
    let Some(unit) = own_handed_over_unit(previous) else {
        return;
    };
    let _ = std::fs::write(previous.join("cgroup.kill"), "1");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while std::fs::read_to_string(previous.join("cgroup.events"))
        .is_ok_and(|text| text.lines().any(|line| line == "populated 1"))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for directory in [previous, unit] {
        let _ = std::fs::remove_dir(directory);
    }
}

/// Applies `limit` to `runs/memory.max`: a byte ceiling while memory protection
/// is on, or `"max"` when `kernel.resource_protection.memory` is turned off.
pub fn apply_memory_limit(runs: &Path, limit: MemoryLimit) {
    match limit {
        MemoryLimit::Unlimited => {
            let fields =
                serde_json::json!({"runs": runs.display().to_string(), "memory_max": "max"});
            match std::fs::write(runs.join("memory.max"), "max") {
                Ok(()) => crate::logging::info_with_fields(
                    "process_resources.cgroup",
                    "agent work memory limit cleared because kernel.resource_protection.memory is false",
                    fields,
                ),
                Err(error) => crate::logging::warn_with_fields(
                    "process_resources.cgroup",
                    format!("failed to clear agent memory limit: {error}"),
                    fields,
                ),
            }
        }
        MemoryLimit::Bounded(limit) => limit_memory(runs, limit),
    }
}

/// All agent work of the kernel together holds at most `limit` (`memory.max`
/// of `runs`, swap already off): past it the memory controller kills inside
/// `runs`, the process holding most first, and the kernel, the OS and the
/// rest of the machine keep their memory. A hard limit, not `memory.high`: a
/// workload held at `memory.high` stalls in reclaim with no end and no reason
/// (and a unit's `memory.high` is the exhaustion throttle's). One limit for
/// the whole of `runs`, not one per unit: limits per unit would not bound
/// their sum, and one agent may use all agent work's share.
fn limit_memory(runs: &Path, limit: Option<u64>) {
    let fields = serde_json::json!({"runs": runs.display().to_string(), "memory_max_bytes": limit});
    let Some(limit) = limit else {
        crate::logging::warn_with_fields(
            "process_resources.cgroup",
            "agent memory has no limit: the machine's memory is unknown",
            fields,
        );
        return;
    };
    match std::fs::write(runs.join("memory.max"), limit.to_string()) {
        Ok(()) => crate::logging::info_with_fields(
            "process_resources.cgroup",
            "agent work holds at most the machine's memory less the kernel's and the OS reserve; past it the memory controller ends the process holding most",
            fields,
        ),
        Err(error) => crate::logging::warn_with_fields(
            "process_resources.cgroup",
            format!("agent memory has no limit: {error}"),
            fields,
        ),
    }
}

/// The weight applies only where the parent delegates the CPU controller.
fn weigh_cpu(parent: &Path, budget: &Path) {
    let delegated = std::fs::read_to_string(parent.join("cgroup.subtree_control"))
        .is_ok_and(|controllers| controllers.split_whitespace().any(|name| name == "cpu"));
    let outcome = if delegated {
        std::fs::write(budget.join("cpu.weight"), WORKLOAD_CPU_WEIGHT).map_err(|e| e.to_string())
    } else {
        Err("the parent cgroup does not delegate the cpu controller".into())
    };
    if let Err(error) = outcome {
        crate::logging::warn_with_fields(
            "process_resources.cgroup",
            "agent work keeps the kernel's CPU share; give the kernel's service Delegate=cpu",
            serde_json::json!({"parent": parent.display().to_string(), "error": error}),
        );
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn delegated_parent() -> Option<PathBuf> {
    if let Some(parent) = TEST_PARENT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return delegated_parent_of(&parent.join("kernel"), can_create_budget);
    }
    None
}

#[cfg(any(test, feature = "test-support"))]
static TEST_PARENT_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub struct TestParentGuard;

#[cfg(any(test, feature = "test-support"))]
impl Drop for TestParentGuard {
    fn drop(&mut self) {
        *TEST_PARENT_OVERRIDE
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn override_delegated_parent(parent: PathBuf) -> TestParentGuard {
    *TEST_PARENT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(parent);
    TestParentGuard
}

#[cfg(any(test, feature = "test-support"))]
fn delegated_parent_of(own: &Path, can_create: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let parent = own.parent()?;
    let controllers = std::fs::read_to_string(parent.join("cgroup.subtree_control")).ok()?;
    (controllers.split_whitespace().any(|name| name == "memory") && can_create(parent))
        .then(|| parent.to_path_buf())
}

#[cfg(any(test, feature = "test-support"))]
fn can_create_budget(parent: &Path) -> bool {
    let probe = parent.join(format!("chariox-probe-{}", std::process::id()));
    let created = std::fs::create_dir(&probe).is_ok();
    let _ = std::fs::remove_dir(&probe);
    created
}

/// The cgroups whose limits bound the workloads: the kernel's own and its
/// ancestors.
pub fn bounding() -> Vec<PathBuf> {
    crate::runtime::containment::root()
        .map(|root| {
            root.ancestors()
                .take_while(|path| path.starts_with("/sys/fs/cgroup"))
                .map(Path::to_path_buf)
                .collect()
        })
        .unwrap_or_default()
}

/// How much more a limited cgroup can hold before its limit, without swap.
pub fn headroom(path: &Path) -> Option<u64> {
    let limit = std::fs::read_to_string(path.join("memory.max"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(limit.saturating_sub(unreclaimable(path)?))
}

/// Charged memory minus the page cache the cgroup can drop (tmpfs stays).
pub fn unreclaimable(path: &Path) -> Option<u64> {
    let current = std::fs::read_to_string(path.join("memory.current"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    let stat = std::fs::read_to_string(path.join("memory.stat")).ok()?;
    let value = |key: &str| {
        stat.lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    Some(current.saturating_sub(value("file ").saturating_sub(value("shmem "))))
}

/// How long a unit's counters stay good for every watcher of the pool. Each
/// watch ticks every 250 ms and asks about every unit, so without this N
/// watchers read N units' files N times per tick.
const COUNTERS_TTL: std::time::Duration = std::time::Duration::from_millis(250);

/// `unreclaimable` of each unit, read at most once per `COUNTERS_TTL` however
/// many watchers ask.
#[derive(Default)]
pub struct CounterCache {
    entries: Mutex<BTreeMap<PathBuf, (std::time::Instant, Option<u64>)>>,
}

impl CounterCache {
    pub fn unreclaimable(&self, path: &Path) -> Option<u64> {
        let now = std::time::Instant::now();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, value)) = entries.get(path) {
            if now.saturating_duration_since(*at) < COUNTERS_TTL {
                return *value;
            }
        }
        // Units that ended stop being asked about; their entries go.
        entries.retain(|_, (at, _)| now.saturating_duration_since(*at) < COUNTERS_TTL * 8);
        let value = unreclaimable(path);
        entries.insert(path.to_path_buf(), (now, value));
        value
    }
}

/// Removes a cgroup and its descendants bottom-up; a populated one stays.
fn remove_empty(path: &Path) {
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                remove_empty(&entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("pc-cgroup-{:016x}", rand::random::<u64>()));
        let runs = root.join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        (root, runs)
    }

    // b3, 2026-11-18: cargo in agent terminals held every CPU and the kernel's
    // relay link dropped. Agent work runs at a tenth of the kernel's weight.
    #[test]
    fn agent_work_yields_the_cpu_to_the_kernel_where_cpu_is_delegated() {
        let (root, runs) = fixture();
        std::fs::write(root.join("cgroup.subtree_control"), "cpu memory\n").unwrap();
        let budget = Budget::create_at(runs.clone(), MemoryLimit::Bounded(None));
        assert_eq!(
            std::fs::read_to_string(runs.join("cpu.weight")).unwrap(),
            WORKLOAD_CPU_WEIGHT
        );
        std::fs::remove_file(runs.join("cpu.weight")).unwrap();
        std::fs::write(root.join("cgroup.subtree_control"), "memory\n").unwrap();
        let memory_only = Budget::create_at(runs.clone(), MemoryLimit::Bounded(None));
        assert!(!runs.join("cpu.weight").exists());
        drop((budget, memory_only));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Ending a run this program took over by its path can remove the unit
    /// directory another of its runs still names: the next run of that owner
    /// gets a unit that exists.
    #[test]
    fn a_unit_removed_under_a_live_hold_is_made_again() {
        let (root, runs) = fixture();
        let budget = Budget::create_at(runs.clone(), MemoryLimit::Bounded(None));
        let first = budget.unit("owner").unwrap();
        std::fs::remove_dir(&first.path).unwrap();
        let next = budget.unit("owner").unwrap();
        assert!(next.path.is_dir(), "the owner's next run has no unit");
        assert_ne!(next.path, first.path);
        drop((first, next));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A hot reload hands over the paths of its runs: only one under this
    /// kernel's `runs` is taken, never a directory elsewhere.
    #[test]
    fn only_a_run_of_this_kernels_runs_is_adopted() {
        let (root, runs) = fixture();
        let budget = Budget::create_at(runs.clone(), MemoryLimit::Bounded(None));
        for path in [
            runs.join("unit-a/process-b"),
            root.join("elsewhere/unit-a/process-b"),
            runs.join("unit-a/kernel"),
        ] {
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("cgroup.procs"), "").unwrap();
            std::fs::write(path.join("cgroup.kill"), "").unwrap();
        }
        let adopted = Domain::adopt(&budget, "owner", &runs.join("unit-a/process-b"))
            .expect("this kernel's run")
            .expect("its cgroup opens");
        assert_eq!(adopted.path(), runs.join("unit-a/process-b"));
        assert!(
            Domain::adopt(&budget, "owner", &root.join("elsewhere/unit-a/process-b")).is_none()
        );
        assert!(Domain::adopt(&budget, "owner", &runs.join("unit-a/kernel")).is_none());
        std::mem::forget(adopted);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn b4_a_vanished_unit_recreates_instead_of_failing_domain_create() {
        let (root, runs) = fixture();
        let budget = Budget::create_at(runs.clone(), MemoryLimit::Bounded(None));
        let first = Domain::create(&budget, "agent-1").expect("first domain");
        let first_unit = first.unit.path.clone();
        // External cleanup removes both the empty leaf and its now-empty unit
        // while `first` still holds the cached `Arc<Unit>`.
        std::fs::remove_dir_all(first.path()).unwrap();
        std::fs::remove_dir(&first_unit).unwrap();
        let second = Domain::create(&budget, "agent-1")
            .expect("vanished cached unit must be recreated instead of degrading out of cgroups");
        assert!(second.path().is_dir(), "fresh domain directory must exist");
        assert_ne!(
            second.unit.path, first_unit,
            "recreated unit must use a fresh directory"
        );
        drop((second, first, budget));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn own_handed_over_unit_matches_pid_runs_layout() {
        let pid = std::process::id();
        let valid = PathBuf::from(format!(
            "/sys/fs/cgroup/system.slice/chariox-{pid}/runs/unit-a/process-b"
        ));
        assert_eq!(
            own_handed_over_unit(&valid),
            Some(Path::new(&format!(
                "/sys/fs/cgroup/system.slice/chariox-{pid}/runs/unit-a"
            )))
        );
        let other_pid = PathBuf::from(format!(
            "/sys/fs/cgroup/system.slice/chariox-{}/runs/unit-a/process-b",
            pid + 1
        ));
        assert_eq!(own_handed_over_unit(&other_pid), None);
        let traversal = PathBuf::from(format!(
            "/sys/fs/cgroup/system.slice/chariox-{pid}/runs/unit-a/../unit-b/process-b"
        ));
        assert_eq!(own_handed_over_unit(&traversal), None);
    }

    #[test]
    fn adopts_earlier_life_across_managed_sibling_launch_cgroups() {
        let base = std::env::temp_dir().join(format!(
            "chariox-cgroup-sibling-adopt-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let unit = base.join("unit-managed");
        let current_runs = unit.join("kernel-100-1/chariox-201/runs");
        let prior_process = unit.join("kernel-100-0/chariox-200/runs/unit-a/process-b");
        let other_unit_process =
            base.join("unit-other/kernel-100-0/chariox-200/runs/unit-a/process-b");
        let non_launch_sibling = unit.join("supervisor/chariox-200/runs/unit-a/process-b");
        std::fs::create_dir_all(&current_runs).unwrap();
        for path in [&prior_process, &other_unit_process, &non_launch_sibling] {
            std::fs::create_dir_all(path).unwrap();
            std::fs::write(path.join("cgroup.procs"), "").unwrap();
            std::fs::write(path.join("cgroup.kill"), "").unwrap();
        }
        let budget = Budget::create_at(current_runs, MemoryLimit::Bounded(None));
        let adopted = Domain::adopt_earlier_life(&budget, &prior_process)
            .expect("earlier managed launch sibling under the same unit must be adopted");
        assert_eq!(adopted.path(), prior_process);
        assert!(
            Domain::adopt_earlier_life(&budget, &other_unit_process).is_none(),
            "launch sibling from another unit must be rejected"
        );
        assert!(
            Domain::adopt_earlier_life(&budget, &non_launch_sibling).is_none(),
            "non-launch sibling directory must be rejected"
        );
        std::mem::forget(adopted);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn budget_memory_limit_toggles_between_bounded_and_max() {
        let (root, runs) = fixture();
        let budget = Budget::create_at(
            runs.clone(),
            MemoryLimit::Bounded(Some(2 * 1024 * 1024 * 1024)),
        );
        assert_eq!(
            std::fs::read_to_string(runs.join("memory.max")).unwrap(),
            (2u64 * 1024 * 1024 * 1024).to_string()
        );
        budget.set_memory_limit(MemoryLimit::Unlimited);
        assert_eq!(
            std::fs::read_to_string(runs.join("memory.max")).unwrap(),
            "max"
        );
        budget.set_memory_limit(MemoryLimit::Bounded(Some(3 * 1024 * 1024 * 1024)));
        assert_eq!(
            std::fs::read_to_string(runs.join("memory.max")).unwrap(),
            (3u64 * 1024 * 1024 * 1024).to_string()
        );
        drop(budget);

        let unlimited = Budget::create_at(runs.clone(), MemoryLimit::Unlimited);
        assert_eq!(
            std::fs::read_to_string(runs.join("memory.max")).unwrap(),
            "max"
        );
        drop(unlimited);
        let _ = std::fs::remove_dir_all(root);
    }
}
