//! Linux memory controller domains. Only newly created directories are changed.
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use fs2::FileExt;

use super::OomKill;

/// Accounting and ownership for every workload of a pool.
pub(super) struct Budget {
    path: PathBuf,
    /// Held for the budget's life: a neighbour kernel in any PID namespace finds
    /// the directory locked and leaves it. The OS drops it when this process ends.
    _owner_lock: File,
    units: Mutex<BTreeMap<String, Weak<Unit>>>,
}
impl Drop for Budget {
    fn drop(&mut self) {
        remove_empty(&self.path);
    }
}
/// Everything one owner started, however many times its provider restarted, is
/// one accounting unit, with a leaf per workload under it. A leaf only tells the
/// workloads apart; its memory is charged to the unit.
struct Unit {
    path: PathBuf,
    _budget: Arc<Budget>,
}
impl Drop for Unit {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.path);
    }
}

/// Agent and terminal work yields the CPU to the kernel. Under contention the
/// kernel's own cgroup (default weight 100) gets ten times the share of all of
/// it together, so a busy host slows agents, never the kernel's relay link.
const WORKLOAD_CPU_WEIGHT: &str = "10\n";

impl Budget {
    pub fn create() -> Option<Arc<Self>> {
        // A systemd scope has internal processes: use a sibling under its already
        // delegated parent. Do not change controllers on any existing directory.
        Self::create_under(&delegated_parent()?)
    }

    fn create_under(parent: &Path) -> Option<Arc<Self>> {
        // Creating and locking a budget is one step to a neighbour's cleanup, so it
        // never sees a fresh budget that is not locked yet.
        let creating = File::open(parent).ok()?;
        creating.lock_exclusive().ok()?;
        remove_leftovers(parent);
        let path = parent.join(format!(
            "chariox-{}-{}",
            std::process::id(),
            rand::random::<u128>()
        ));
        std::fs::create_dir(&path).ok()?;
        let Some(owner_lock) = hold(&path) else {
            let _ = std::fs::remove_dir(&path);
            return None;
        };
        let budget = Arc::new(Self {
            path,
            _owner_lock: owner_lock,
            units: Mutex::default(),
        });
        (|| -> std::io::Result<()> {
            // Workload swap can keep physical headroom above the emergency
            // margin while allocations stall in reclaim. Keep it off.
            std::fs::write(budget.path.join("cgroup.subtree_control"), "+memory")?;
            std::fs::write(budget.path.join("memory.swap.max"), "0")
        })()
        .ok()?;
        weigh_cpu(parent, &budget.path);
        Some(budget)
    }

    #[cfg(test)]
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

    fn unit(self: &Arc<Self>, key: &str) -> Option<Arc<Unit>> {
        let mut units = self.units.lock().ok()?;
        units.retain(|_, unit| unit.strong_count() > 0);
        if let Some(unit) = units
            .get(key)
            .and_then(Weak::upgrade)
            .filter(|unit| unit.path.is_dir())
        {
            return Some(unit);
        }
        let path = self.path.join(format!("unit-{}", rand::random::<u128>()));
        std::fs::create_dir(&path).ok()?;
        let unit = Arc::new(Unit {
            path,
            _budget: self.clone(),
        });
        units.insert(key.to_string(), Arc::downgrade(&unit));
        drop(units);
        Some(unit)
    }
}

const DRAIN_PASSES: usize = 8;
/// Lets a test end a takeover after fewer passes than a forking workload takes.
#[cfg(test)]
pub(super) static DRAIN_PASSES_OVERRIDE: AtomicUsize = AtomicUsize::new(DRAIN_PASSES);

pub(super) struct Domain {
    path: PathBuf,
    unit: Arc<Unit>,
    /// Set when a takeover fell short: what it moved here is the previous
    /// program's work and outlives this domain.
    members_outlive: AtomicBool,
}
impl Domain {
    pub fn create(budget: &Arc<Budget>, unit_key: &str) -> Option<Self> {
        // If an external cleaner removed the cached unit directory between
        // lookup and `create_dir`, replace the unit once instead of degrading.
        for _ in 0..2 {
            let unit = budget.unit(unit_key)?;
            let path = unit
                .path
                .join(format!("process-{}", rand::random::<u128>()));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    return Some(Self {
                        path,
                        unit,
                        members_outlive: AtomicBool::new(false),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            }
        }
        None
    }
    /// Moves what runs in `previous`, the domain a child of the previous kernel
    /// program was started in (hot reload), into this one and removes the
    /// directories that program left. The program keeps its PID across a hot
    /// reload, so only a domain of this PID's own budget is taken.
    pub fn take_over(&self, previous: &Path) -> bool {
        let Some((unit, budget)) = own_handed_over_ancestors(previous) else {
            return false;
        };
        // A member can fork while it moves: its child starts in `previous`.
        #[cfg(test)]
        let passes = DRAIN_PASSES_OVERRIDE.load(Ordering::Relaxed);
        #[cfg(not(test))]
        let passes = DRAIN_PASSES;
        let mut moved = false;
        for _ in 0..passes {
            let Ok(procs) = std::fs::read_to_string(previous.join("cgroup.procs")) else {
                return false;
            };
            let remaining = parse_members(&procs);
            moved = remaining.is_empty();
            if moved {
                break;
            }
            for member in remaining {
                let _ = std::fs::write(self.path.join("cgroup.procs"), member.to_string());
            }
        }
        if moved {
            for directory in [previous, unit, budget] {
                let _ = std::fs::remove_dir(directory);
            }
        }
        moved
    }
    pub fn pids(&self) -> std::io::Result<Vec<u32>> {
        Ok(parse_members(&std::fs::read_to_string(
            self.path.join("cgroup.procs"),
        )?))
    }
    pub fn owns(&self, pid: u32) -> bool {
        let expected = self
            .path
            .strip_prefix("/sys/fs/cgroup")
            .ok()
            .map(|path| Path::new("/").join(path));
        std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|text| {
            text.lines().any(|line| {
                line.strip_prefix("0::")
                    .is_some_and(|path| Some(Path::new(path)) == expected.as_deref())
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

    pub fn leave_members_running(&self) {
        self.members_outlive.store(true, Ordering::Relaxed);
    }

    pub fn terminate(&self) {
        let _ = std::fs::write(self.path.join("cgroup.kill"), "1");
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
}
impl Drop for Domain {
    fn drop(&mut self) {
        if self.members_outlive.load(Ordering::Relaxed) && !members(&self.path).is_empty() {
            return;
        }
        self.terminate();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while std::fs::read_to_string(self.path.join("cgroup.events"))
            .is_ok_and(|text| text.lines().any(|line| line == "populated 1"))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if let Err(error) = std::fs::remove_dir(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                crate::logging::warn_with_fields(
                    "process_resources.cleanup",
                    "could not remove empty process cgroup",
                    serde_json::json!({"path": self.path, "error": error.to_string()}),
                );
            }
        }
    }
}

fn parse_members(procs: &str) -> Vec<u32> {
    procs.lines().filter_map(|line| line.parse().ok()).collect()
}

/// OOM kills the memory controller counted for the owner's unit. A command's
/// own directory carries no memory files, so every kill of its processes is
/// charged to the unit above it, whichever ancestor's limit fired.
pub(super) fn oom_kills(command: &Path) -> u64 {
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
pub(super) fn oom_kill(command: &Path, baseline: u64) -> Option<OomKill> {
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
        .take_while(|dir| dir.starts_with("/sys/fs/cgroup"))
        .filter_map(|dir| read(dir, "memory.max"))
        .min();
    let bytes = limit.or_else(|| read(unit, "memory.peak")).unwrap_or(0);
    Some(OomKill { kills, bytes })
}

/// What runs in a process domain right now; none when it is gone.
pub(super) fn members(path: &Path) -> Vec<u32> {
    std::fs::read_to_string(path.join("cgroup.procs"))
        .map(|procs| parse_members(&procs))
        .unwrap_or_default()
}

/// Returns `(unit, budget)` only when `previous` is a process cgroup created by
/// this kernel PID's previous program before a hot reload.
fn own_handed_over_ancestors(previous: &Path) -> Option<(&Path, &Path)> {
    if !previous
        .components()
        .all(|component| !matches!(component, std::path::Component::ParentDir))
    {
        return None;
    }
    let unit = previous.parent()?;
    let budget = unit.parent()?;
    let named = |path: &Path, prefix: &str| {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
    };
    (previous.starts_with("/sys/fs/cgroup")
        && named(previous, "process-")
        && named(unit, "unit-")
        && named(budget, &format!("chariox-{}-", std::process::id())))
    .then_some((unit, budget))
}

/// Live members of a previous program's cgroup, ignoring any path outside this
/// kernel PID's own handed-over budget.
pub(super) fn handed_over_members(previous: &Path) -> Vec<u32> {
    if own_handed_over_ancestors(previous).is_none() {
        return Vec::new();
    }
    members(previous)
        .into_iter()
        .filter(|pid| *pid > 1 && *pid != std::process::id())
        .collect()
}

/// Ends every process in a previous program's cgroup and removes its empty
/// directories, after confirming the path belongs to this kernel PID.
pub(super) fn discard_handed_over(previous: &Path) {
    let Some((unit, budget)) = own_handed_over_ancestors(previous) else {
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
    for directory in [previous, unit, budget] {
        let _ = std::fs::remove_dir(directory);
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

fn own() -> Option<PathBuf> {
    let current = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let relative = current.lines().find_map(|line| line.strip_prefix("0::"))?;
    Some(Path::new("/sys/fs/cgroup").join(relative.trim_start_matches('/')))
}

/// The parent of the kernel's own cgroup, when it delegates the memory
/// controller and this user can create the budget's directory there.
pub(super) fn delegated_parent() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(parent) = TEST_PARENT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return delegated_parent_of(&parent.join("kernel"), can_create_budget);
    }
    static PARENT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    PARENT
        .get_or_init(|| delegated_parent_of(&own()?, can_create_budget))
        .clone()
}

#[cfg(test)]
static TEST_PARENT_OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
pub(super) struct TestParentGuard;

#[cfg(test)]
impl Drop for TestParentGuard {
    fn drop(&mut self) {
        *TEST_PARENT_OVERRIDE
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
pub(super) fn override_delegated_parent(parent: PathBuf) -> TestParentGuard {
    *TEST_PARENT_OVERRIDE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(parent);
    TestParentGuard
}

fn delegated_parent_of(own: &Path, can_create: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let parent = own.parent()?;
    let controllers = std::fs::read_to_string(parent.join("cgroup.subtree_control")).ok()?;
    (controllers.split_whitespace().any(|name| name == "memory") && can_create(parent))
        .then(|| parent.to_path_buf())
}

/// A delegated controller does not make the parent writable for this user.
fn can_create_budget(parent: &Path) -> bool {
    let probe = parent.join(format!("chariox-probe-{}", std::process::id()));
    let created = std::fs::create_dir(&probe).is_ok();
    let _ = std::fs::remove_dir(&probe);
    created
}

/// The cgroups whose limits bound the workloads, where they actually run:
/// from the delegated parent their budget lives under, else from the kernel's
/// own cgroup, which they then share.
pub(super) fn bounding() -> Vec<PathBuf> {
    let Some(own) = own() else {
        return Vec::new();
    };
    let parent = delegated_parent();
    bounding_for(Path::new("/sys/fs/cgroup"), &own, |path| {
        parent.as_deref() == Some(path)
    })
}

fn bounding_for(root: &Path, own: &Path, can_create: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    delegated_parent_of(own, can_create)
        .unwrap_or_else(|| own.to_path_buf())
        .ancestors()
        .take_while(|path| path.starts_with(root))
        .map(Path::to_path_buf)
        .collect()
}

/// How much more a limited cgroup can hold before its limit, without swap.
pub(super) fn headroom(path: &Path) -> Option<u64> {
    let limit = std::fs::read_to_string(path.join("memory.max"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(limit.saturating_sub(unreclaimable(path)?))
}

/// Charged memory minus the page cache the cgroup can drop (tmpfs stays).
pub(super) fn unreclaimable(path: &Path) -> Option<u64> {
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
pub(super) struct CounterCache {
    entries: Mutex<BTreeMap<PathBuf, (std::time::Instant, Option<u64>)>>,
}

impl CounterCache {
    pub(super) fn unreclaimable(&self, path: &Path) -> Option<u64> {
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

/// Takes the exclusive lock on a budget directory; `None` when another process
/// holds it (its owner is alive, in whatever PID namespace) or it cannot be locked.
fn hold(path: &Path) -> Option<File> {
    let file = File::open(path).ok()?;
    file.try_lock_exclusive().ok()?;
    Some(file)
}

/// Budgets of kernels that ended without removing them (a crash, a kill): only
/// those nobody holds the lock of, and only directories already empty. A PID
/// says nothing here: a kernel in another PID namespace is alive and invisible.
fn remove_leftovers(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix("chariox-"))
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(pid, _)| pid.parse::<u32>().ok())
        else {
            continue;
        };
        // A hot reload keeps its PID and closes the lock on exec: that previous
        // program's budget is taken over, not swept.
        if pid == std::process::id() {
            continue;
        }
        if let Some(_unowned) = hold(&entry.path()) {
            remove_empty(&entry.path());
        }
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
    use std::fs::File;

    /// root/service.slice/kernel.service, the slice delegating memory and the
    /// kernel's own cgroup limited to 1 GiB.
    fn service() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("pc-cgroup-{:016x}", rand::random::<u64>()));
        let own = root.join("service.slice/kernel.service");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            own.parent().unwrap().join("cgroup.subtree_control"),
            "memory\n",
        )
        .unwrap();
        std::fs::write(own.join("memory.max"), "1073741824\n").unwrap();
        (root, own)
    }

    // b3, 2026-11-18: cargo in agent terminals held every CPU and the kernel's
    // relay link dropped. Agent work runs at a tenth of the kernel's weight.
    #[test]
    fn agent_work_yields_the_cpu_to_the_kernel_where_cpu_is_delegated() {
        let (root, own) = service();
        let parent = own.parent().unwrap();
        std::fs::write(parent.join("cgroup.subtree_control"), "cpu memory\n").unwrap();
        let budget = Budget::create_under(parent).expect("budget");
        assert_eq!(
            std::fs::read_to_string(budget.path.join("cpu.weight")).unwrap(),
            WORKLOAD_CPU_WEIGHT
        );
        std::fs::write(parent.join("cgroup.subtree_control"), "memory\n").unwrap();
        let memory_only = Budget::create_under(parent).expect("budget");
        assert!(!memory_only.path.join("cpu.weight").exists());
        drop((budget, memory_only));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_unwritable_delegated_parent_leaves_the_kernels_own_limit_in_force() {
        let (root, own) = service();
        let bounds = bounding_for(&root, &own, |_| false);
        assert_eq!(bounds.first(), Some(&own), "{bounds:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_writable_delegated_parent_bounds_the_sibling_budget_by_the_parent_only() {
        let (root, own) = service();
        let bounds = bounding_for(&root, &own, |_| true);
        assert_eq!(bounds.first(), own.parent().map(Path::to_path_buf).as_ref());
        assert!(!bounds.contains(&own), "{bounds:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A kernel in another PID namespace owns this budget: its PID is not in this
    /// namespace's /proc, but it holds the budget's lock.
    fn foreign_budget(parent: &Path, pid: u32) -> PathBuf {
        let path = parent.join(format!("chariox-{pid}-{}", rand::random::<u128>()));
        std::fs::create_dir(&path).unwrap();
        path
    }

    // Restart-stall drill, 2026-11-22: a copy of the kernel in a private PID
    // namespace removed the live kernel's empty budgets because it could not see
    // the live PID.
    #[test]
    fn b1_a_live_owner_in_another_pid_namespace_keeps_its_budgets() {
        use fs2::FileExt;
        let (root, own) = service();
        let parent = own.parent().unwrap();
        let live = foreign_budget(parent, 4_000_000_001);
        std::fs::create_dir(live.join("unit-a")).unwrap();
        let owner = File::open(&live).unwrap();
        owner.try_lock_exclusive().unwrap();
        let neighbour = Budget::create_under(parent).expect("budget");
        assert!(live.join("unit-a").is_dir(), "live owner's unit removed");
        assert!(live.is_dir(), "live owner's budget removed");
        drop((neighbour, owner));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn b2_a_budget_nobody_holds_is_a_leftover_and_a_populated_one_stays() {
        let (root, own) = service();
        let parent = own.parent().unwrap();
        let dead = foreign_budget(parent, 4_000_000_002);
        std::fs::create_dir(dead.join("unit-a")).unwrap();
        let populated = foreign_budget(parent, 4_000_000_003);
        std::fs::create_dir(populated.join("unit-a")).unwrap();
        // A populated cgroup cannot be removed: stands in with a file the
        // directory removal refuses.
        std::fs::write(populated.join("unit-a/cgroup.procs"), "1\n").unwrap();
        let neighbour = Budget::create_under(parent).expect("budget");
        assert!(!dead.exists(), "leftover kept");
        assert!(populated.join("unit-a").is_dir(), "populated unit removed");
        drop(neighbour);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Runs as the owner process of b3: makes a budget and ends without cleanup.
    #[test]
    fn b3_owner_process_helper() {
        let Ok(parent) = std::env::var("CGROUP_TEST_OWNER_PARENT") else {
            return;
        };
        let budget = Budget::create_under(Path::new(&parent)).expect("budget");
        std::fs::create_dir(budget.path.join("unit-a")).unwrap();
        println!("BUDGET {}", budget.path.display());
        std::mem::forget(budget);
        std::process::exit(0);
    }

    // Kernel restart: the previous instance ended (kill -9) and the next one in
    // the same slice cleans what it left.
    #[test]
    fn b3_a_restarted_kernel_cleans_its_previous_instances_budgets() {
        let (root, own) = service();
        let parent = own.parent().unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .arg("runtime::process_resources::cgroup::tests::b3_owner_process_helper")
            .env("CGROUP_TEST_OWNER_PARENT", parent)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let left = text
            .lines()
            .find_map(|line| line.split_once("BUDGET ").map(|(_, path)| path.trim()))
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("owner made no budget: {text}"));
        assert!(left.join("unit-a").is_dir(), "owner left nothing behind");
        // On cgroupfs the control files (cgroup.subtree_control) are virtual and
        // vanish with the directory; on this temporary fixture they are plain files.
        for entry in std::fs::read_dir(&left).unwrap().flatten() {
            if entry.file_type().unwrap().is_file() {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }
        let restarted = Budget::create_under(parent).expect("budget");
        assert!(!left.exists(), "previous instance's budget kept");
        drop(restarted);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn b4_a_vanished_unit_recreates_instead_of_failing_domain_create() {
        let (root, own) = service();
        let parent = own.parent().unwrap();
        let budget = Budget::create_under(parent).expect("budget");
        let first = Domain::create(&budget, "agent-1").expect("first domain");
        let first_unit = first.unit.path.clone();
        // External cleanup removes both the empty leaf and its now-empty unit
        // while `first` still holds the cached `Arc<Unit>`.
        std::fs::remove_dir(first.path()).unwrap();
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
}
