// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Resource domains for kernel-owned providers and terminals. The kernel never
//! joins a workload's domain; observations and termination share its ownership.
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub mod background;
mod control;
mod disk_use;
mod exhaustion;
pub use exhaustion::kernel_protection;
mod growth_window;
use control::WatchCommand;
#[cfg(any(test, feature = "test-support"))]
pub use control::{
    age_samples_for_test, hold_registry_for_test, pause_sampling_for_key,
    register_paused_process_for_test, register_running_command_for_test, stop_released,
};
pub use control::{
    end_owner, lists_process, outside_ended_for_key, start_now_for_key, stop_for_key,
};
pub use control::{ProcessControlOutcome, ProcessControlResult, ProcessControlTarget};
pub use handover::{
    adopt_released, discard_handed_over_cgroup, hand_over_released, ReleasedJobs,
    UnreadableReleased,
};

/// The commands whose admission has stopped them, for a kernel that replaces
/// its program in place.
pub fn hand_over_admission() -> Vec<HeldCommand> {
    let pool = pool::Pool::shared();
    // A workload memory exhaustion froze would stay stopped under the next
    // program, which starts without that state: let it go before the handover.
    pool.release_for_handover();
    pool.held_commands()
}
mod admission;

pub fn command_line(argv: &[String]) -> String {
    admission::display(argv)
}

mod launch;
pub use launch::LaunchWait;
pub use launch::{LaunchAdmission, LaunchPermit, MemoryHold};
mod handover;
mod pool;
#[cfg(unix)]
mod process_environment;

pub fn configure(settings: crate::config::ResourceProtection) {
    pool::Pool::shared().configure(settings);
    check_kernel_protection();
}

/// The kernel's own cgroup protects its memory (`memory.min`) so agents using
/// the rest of the machine never push it out. The unit templates and Setup set
/// it; where a kernel finds it short of what it needs (the 2 GiB default, or a
/// quarter above what it has measurably used) it raises it itself through its
/// service manager, then says what it did. Once at start, then when its own
/// peak asks for more.
pub fn check_kernel_protection() {
    // Tests never ask the host's service manager for anything.
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return;
    }
    static TRIED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Some((protected, wanted)) = kernel_protection() else {
        return;
    };
    let fields = serde_json::json!({"memory_min_bytes": protected, "wanted_bytes": wanted});
    // Each wanted size is said and tried once.
    if TRIED.fetch_max(wanted, std::sync::atomic::Ordering::Relaxed) >= wanted {
        return;
    }
    if protected >= wanted {
        crate::logging::info_with_fields(
            "process_resources.kernel_protection",
            "the kernel's memory is protected from agent workloads",
            fields,
        );
        return;
    }
    let raised = exhaustion::raise_protection(wanted);
    // What holds is read back, not assumed: the kernel's own cgroup and every
    // level above it must carry the minimum.
    let after = kernel_protection().map_or(0, |(protected, _)| protected);
    if after >= wanted {
        crate::logging::info_with_fields(
            "process_resources.kernel_protection",
            "the kernel's memory is protected from agent workloads (raised by the kernel itself)",
            serde_json::json!({"memory_min_bytes": after, "wanted_bytes": wanted}),
        );
    } else {
        crate::logging::warn_with_fields(
            "process_resources.kernel_protection",
            format!(
                "the kernel's memory is not protected ({}): {}",
                raised.err().unwrap_or_else(|| "a level above the kernel does not carry the minimum".into()),
                exhaustion::protection_hint()
            ),
            serde_json::json!({"memory_min_bytes": after, "wanted_bytes": wanted}),
        );
    }
}

mod projection;
mod sampling;
mod tool_commands;
pub use tool_commands::ToolCommand;
use tool_commands::{MatchedCommands, OpenTools};
mod session_sweep;
mod still;
#[cfg(all(target_os = "linux", any(test, feature = "test-support")))]
pub use still::hold_ticking_command_at_for_test;
pub use still::{
    still_command_for_key, still_command_for_key_with_output, CommandDecisions, StillCommand,
    QUIET_AFTER_MS, STILL_AFTER_MS,
};
mod submissions;
mod terminal_groups;
mod waits;
pub use admission::WaitReason;
pub use admission::{adopt_admission, volume_floor, HeldCommand};
#[cfg(any(test, feature = "test-support"))]
pub use projection::released_keys_for_session;
pub use projection::same_to_clients;
pub use projection::SessionProcessState;
pub use projection::Waiting;
pub use projection::{for_session, keys_for_session, try_for_session};
pub use projection::{SessionProcess, SessionProcessOwner};
pub use session_sweep::SessionSweep;
pub use submissions::Submissions;
#[cfg(any(test, feature = "test-support"))]
pub use waits::push_for_tests as push_wait_event;
pub use waits::size;
pub use waits::{
    take_scope_kills, take_wait_events, ExhaustionStep, ScopeKill, WaitChange, WaitEvent,
};
#[cfg(test)]
mod admission_tests;
#[cfg(target_os = "linux")]
mod cgroup;
mod record;
use record::RunRecord;
#[cfg(target_os = "macos")]
pub use record::Signal;
pub use record::{EndKind, EndPoll};
/// Processes of one domain the memory controller killed, and the limit that
/// bound it: the smallest `memory.max` from the domain up, else its peak use
/// (0 when the host reports neither).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OomKill {
    pub kills: u64,
    pub bytes: u64,
}

impl OomKill {
    /// What the owner tells its reader, in one plain line.
    pub fn notice(&self) -> String {
        let at = match self.bytes {
            0 => String::new(),
            bytes => format!(" at {:.1} GiB", bytes as f64 / (1u64 << 30) as f64),
        };
        format!(
            "killed: out of memory ({} process(es) killed by the memory controller{at})",
            self.kills
        )
    }
}

/// Tells a reader a process ended by a signal, not by its own exit.
pub fn signal_notice(signal: i32) -> String {
    let name = match signal {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGKILL => "SIGKILL",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGTERM => "SIGTERM",
        _ => return format!("killed by signal {signal}"),
    };
    format!("killed by signal {signal} ({name})")
}

#[cfg(test)]
mod exhaustion_tests;
#[cfg(test)]
mod pressure_tests;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod started_ways_tests;
#[cfg(test)]
mod tests;

pub use sampling::ProcessSample;
const MIB: u64 = 1024 * 1024;
/// A kernel short of descriptors for long says so once per this interval.
const SHORT_LOG_INTERVAL: Duration = Duration::from_secs(60);
const INTERVAL: Duration = Duration::from_millis(250);
/// Consecutive quiet ticks at full cadence before an idle watcher backs off.
const IDLE_BACKOFF_TICKS: u8 = 8;
/// Slowest cadence for a steady workload with no pressure, holds, or disk writes.
const IDLE_MAX_INTERVAL: Duration = Duration::from_secs(15);
/// Slowest cadence while a provider run has an open tool call (for example a
/// `sleep 60 && build` command or a tool awaiting approval): still slows down
/// from 4 Hz while quiet, yet detects a late-starting heavy child well within
/// the 5 s runaway horizon.
const OPEN_TOOL_MAX_INTERVAL: Duration = Duration::from_secs(1);
/// A measurement this old counts without a second look.
const FRESH_SAMPLE_MS: u64 = 5_000;
/// A quiet workload is measured again only after `IDLE_MAX_INTERVAL`; until then,
/// with some room for a late tick, its last measurement counts while the process runs.
const KEPT_SAMPLE_MS: u64 = IDLE_MAX_INTERVAL.as_millis() as u64 + FRESH_SAMPLE_MS;
/// Maximum exponential shift (2^6 * 250ms = 16s, clamped to `IDLE_MAX_INTERVAL`).
const IDLE_MAX_BACKOFF_SHIFT: u8 = 6;
/// Per-process RSS change below which a tick counts as steady.
const IDLE_RESIDENT_DELTA: u64 = MIB;
/// Per-command written-bytes change below which a tick counts as steady.
const IDLE_WRITE_DELTA: u64 = 64 * 1024;
/// Per-process CPU rate (millicores; 100 = 10% of one core) at or above which
/// a tick counts as active rather than steady.
const IDLE_CPU_MILLICORES: u64 = 100;

#[cfg(test)]
fn watch_interval(quiet_ticks: u8) -> Duration {
    watch_interval_capped(quiet_ticks, IDLE_MAX_INTERVAL)
}

fn watch_interval_capped(quiet_ticks: u8, max_interval: Duration) -> Duration {
    if quiet_ticks < IDLE_BACKOFF_TICKS {
        return INTERVAL;
    }
    let shift = u32::from((quiet_ticks - IDLE_BACKOFF_TICKS + 1).min(IDLE_MAX_BACKOFF_SHIFT));
    INTERVAL.saturating_mul(1u32 << shift).min(max_interval)
}
/// Minimum span between two samples before dividing resident or write growth
/// by elapsed time, preventing control wakeups from amplifying a single chunk.
const RATE_MIN_MS: u64 = 100;

#[cfg(unix)]
pub fn validate_executable(
    program: &str,
    cwd: Option<&std::path::Path>,
    path: Option<&std::ffi::OsStr>,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    let cwd = cwd.unwrap_or_else(|| Path::new("."));
    let executable = |path: &Path| {
        std::fs::metadata(cwd.join(path))
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    };
    let available = if program.contains('/') {
        executable(Path::new(program))
    } else {
        let path = path.unwrap_or_else(|| {
            std::ffi::OsStr::new("/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        });
        std::env::split_paths(path).any(|directory| executable(&directory.join(program)))
    };
    if !available {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "provider executable is missing or not executable; install it and retry",
        ));
    }
    Ok(())
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub struct DelegatedParentTestGuard {
    _guard: cgroup::TestParentGuard,
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub fn override_delegated_parent_for_test(parent: std::path::PathBuf) -> DelegatedParentTestGuard {
    DelegatedParentTestGuard {
        _guard: cgroup::override_delegated_parent(parent),
    }
}

#[cfg(target_os = "linux")]
pub const RESOURCE_GROUP_UNAVAILABLE_EXIT: i32 = 125;
#[cfg(target_os = "linux")]
pub const RESOURCE_GROUP_UNAVAILABLE_NOTICE: &str =
    "The command did not run because its resource group was unavailable. It is safe to retry.";

/// A run's containment (`runtime::containment`): what its processes join
/// between fork and exec, and its record (`record::RunRecord`), the one owner
/// of how they end and when its leader may be reaped.
#[derive(Clone)]
pub struct Run(Arc<RunRecord>);

impl Run {
    /// A run of its own for processes of `unit` that no memory watch follows
    /// (an account server); refused when the kernel has no cgroup of its own.
    pub fn new(unit: &str) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        return Ok(Self(Arc::new(RunRecord::new(cgroup::Domain::create(
            &pool::Pool::shared().budget()?,
            unit,
        )?))));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = unit;
            Ok(Self(Arc::new(RunRecord::new())))
        }
    }

    /// The child joins the run between fork and exec: before it runs any code
    /// of its own, so all it starts, in any session, is inside (Linux). On
    /// macOS it leads a session and process group of its own. Keep the run
    /// until the spawn has returned.
    #[cfg(unix)]
    pub fn join(&self, command: &mut std::process::Command) {
        use std::os::unix::process::CommandExt;
        let join = self.joining();
        // SAFETY: the hook makes only async-signal-safe calls.
        unsafe { command.pre_exec(join) };
    }

    #[cfg(unix)]
    pub fn join_async(&self, command: &mut tokio::process::Command) {
        let join = self.joining();
        // SAFETY: the hook makes only async-signal-safe calls.
        unsafe { command.pre_exec(join) };
    }

    #[cfg(target_os = "linux")]
    fn joining(&self) -> impl Fn() -> std::io::Result<()> + Send + Sync + 'static {
        let procs = self.0.domain.join_fd();
        move || {
            // "0" moves the writing process.
            // SAFETY: a descriptor the spawning caller keeps open, and a one-byte buffer.
            if unsafe { libc::write(procs, b"0".as_ptr().cast(), 1) } == 1 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn joining(&self) -> impl Fn() -> std::io::Result<()> + Send + Sync + 'static {
        || {
            // SAFETY: getsid, getpid and setsid are async-signal-safe.
            unsafe {
                if libc::getsid(0) == libc::getpid() || libc::setsid() >= 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            }
        }
    }

    /// What a shell writes "0" to before it execs the workload, for a spawn
    /// that takes no hook (a PTY).
    #[cfg(target_os = "linux")]
    pub fn procs_path(&self) -> std::path::PathBuf {
        self.0.domain.path().join("cgroup.procs")
    }

    /// `leader` was spawned by a join: on macOS it leads the run's group.
    pub fn started(&self, leader: u32) {
        #[cfg(target_os = "macos")]
        self.0.group.record(leader);
        #[cfg(not(target_os = "macos"))]
        let _ = leader;
    }

    /// The run this kernel started (this program or the one before a hot
    /// reload) at `path`, as `Run::path` named it.
    #[cfg(target_os = "linux")]
    pub fn adopt(path: &std::path::Path) -> Option<Self> {
        Self::handed_over(path)?.ok()
    }

    /// Ends the run a record at `path` names, which this kernel life or an
    /// earlier one started, and whether nothing runs there any more within a
    /// second. A run this kernel cannot take is not ended here: it counts as
    /// ended only once it is empty, so whoever keeps the record waits for it.
    #[cfg(target_os = "linux")]
    pub fn end_recorded(path: &std::path::Path) -> bool {
        match Self::recorded(path) {
            Some(run) => run.end(),
            None => !cgroup::populated(path),
        }
    }

    /// As `end_recorded`, one step that never waits: whoever keeps the record
    /// asks again on its next read.
    #[cfg(target_os = "linux")]
    pub fn request_end_recorded(path: &std::path::Path) -> bool {
        match Self::recorded(path) {
            Some(run) => {
                run.request_end(EndKind::Whole);
                run.poll_end() == EndPoll::Ended
            }
            None => !cgroup::populated(path),
        }
    }

    /// The run at `path`, this kernel life's or an earlier one's.
    #[cfg(target_os = "linux")]
    fn recorded(path: &std::path::Path) -> Option<Self> {
        Self::adopt(path).or_else(|| {
            Some(Self(Arc::new(RunRecord::new(
                cgroup::Domain::adopt_earlier_life(&pool::Pool::shared().budget().ok()?, path)?,
            ))))
        })
    }

    /// The run `pid` runs in, when it is one of this kernel's.
    #[cfg(target_os = "linux")]
    pub fn of_process(pid: u32) -> Option<Self> {
        let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        let relative = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
        Self::adopt(&std::path::Path::new("/sys/fs/cgroup").join(relative.trim_start_matches('/')))
    }

    /// Keeps the run's freeze from completing, as a member the host cannot
    /// freeze in time would.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn never_frozen_for_test(&self) {
        self.freezes_fail_for_test(usize::MAX);
    }

    /// The run's next `times` freezes do not complete.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn freezes_fail_for_test(&self, times: usize) {
        cgroup::UNFREEZABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.0.domain.path().to_path_buf(), times);
    }

    /// The run's next `times` member reads fail, as a descriptor shortage
    /// would.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn reads_fail_for_test(&self, times: usize) {
        cgroup::UNREADABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.0.domain.path().to_path_buf(), times);
    }

    /// The run's member reads at `path` fail `times` more times, as a
    /// descriptor shortage would: for a run a test did not create itself.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn reads_fail_at_for_test(path: &std::path::Path, times: usize) {
        cgroup::UNREADABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_path_buf(), times);
    }

    /// The next `times` opens of the run's cgroup at `path` fail, as a
    /// descriptor shortage would.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn opens_fail_at_for_test(path: &std::path::Path, times: usize) {
        cgroup::UNOPENABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_path_buf(), times);
    }

    /// The next `times` pins of member `pid` fail, as a descriptor shortage
    /// would.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn pins_fail_for_test(pid: u32, times: usize) {
        cgroup::UNPINNABLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid, times);
    }

    /// Runs `hook` on this thread between a member's check and its signal.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn after_member_check_for_test(hook: Option<Box<dyn FnMut(u32)>>) {
        cgroup::AFTER_MEMBER_CHECK.with(|current| *current.borrow_mut() = hook);
    }

    /// How often the cgroup at `path` waits for a later removal.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn removals_pending_for_test(path: &std::path::Path) -> usize {
        cgroup::removals_pending(path)
    }

    /// Where the run is, for a record a later kernel life reads (`Run::adopt`).
    #[cfg(target_os = "linux")]
    pub fn path(&self) -> &std::path::Path {
        self.0.domain.path()
    }

    /// A kill of `pid` this run's end sends from here on stays withheld, as
    /// for a member asleep where no signal is taken.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn withhold_kill_for_test(pid: u32, withheld: bool) {
        let mut pids = cgroup::WITHHELD.lock().unwrap_or_else(|e| e.into_inner());
        if withheld {
            pids.insert(pid, 0);
        } else {
            pids.remove(&pid);
        }
    }

    /// How many kills of its run `pid` outlived since they are withheld.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn kills_withheld_for_test(pid: u32) -> usize {
        let pids = cgroup::WITHHELD.lock().unwrap_or_else(|e| e.into_inner());
        pids[&pid]
    }

    /// Asks the record for an end (`RunRecord::request_end`); never blocks.
    pub fn request_end(&self, kind: EndKind) {
        self.0.request_end(kind);
    }

    /// One bounded step of the end asked for (`RunRecord::poll_end`).
    pub fn poll_end(&self) -> EndPoll {
        self.0.poll_end()
    }

    /// As `RunRecord::others_alive`.
    pub fn others_alive(&self, leader: u32) -> usize {
        self.0.others_alive(leader)
    }

    /// Whether the leader's owner may reap it (`RunRecord::may_reap`).
    pub fn may_reap(&self) -> bool {
        self.0.may_reap()
    }

    /// As `ProcessDomain::finish_end_later`, for a run no watch follows (a
    /// job whose leader exited during a hot reload), listed under `owner`
    /// of `session_id`. The previous program started it, before any end of
    /// an owner this one records.
    pub fn finish_end_later(&self, session_id: &str, owner: SessionProcessOwner) -> EndHandover {
        EndHandover {
            run: LeftRun::Run(self.clone()),
            listing: Some(projection::Listing {
                session_id: session_id.to_string(),
                owner,
                opened_by: None,
            }),
            watch: None,
            started: 0,
        }
    }

    /// What the next program needs to end the run (hot reload).
    #[cfg(target_os = "linux")]
    fn hand_over(&self) -> std::path::PathBuf {
        self.path().to_path_buf()
    }

    #[cfg(target_os = "macos")]
    fn hand_over(&self) -> Option<crate::runtime::containment::GroupHandover> {
        self.0.group.hand_over()
    }

    /// The run the previous program handed over (`hand_over`); none when it
    /// is no run of this kernel's, an error while its cgroup cannot be opened
    /// (short of descriptors).
    #[cfg(target_os = "linux")]
    fn handed_over(path: &std::path::Path) -> Option<std::io::Result<Self>> {
        let unit = path.parent()?.file_name()?.to_string_lossy().into_owned();
        let domain = cgroup::Domain::adopt(&pool::Pool::shared().budget().ok()?, &unit, path)?;
        Some(domain.map(|domain| Self(Arc::new(RunRecord::new(domain)))))
    }

    #[cfg(target_os = "macos")]
    fn handed_over(group: Option<crate::runtime::containment::GroupHandover>) -> Option<Self> {
        Some(Self(Arc::new(RunRecord::adopted(group.map_or_else(
            crate::runtime::containment::RunGroup::default,
            crate::runtime::containment::RunGroup::adopt,
        )))))
    }

    /// Ends `leader` and what still descends from it, and leaves the jobs it
    /// detached on purpose in the run (a provider restart, not a Stop): one
    /// step, which a caller's retry continues from the chosen members.
    pub fn end_tree_of(&self, leader: u32) -> EndPoll {
        self.request_end(EndKind::Selective { leader });
        self.poll_end()
    }

    /// Ends every process of the run, for a caller with no tick of its own
    /// to retry on: whether none runs any more within a second.
    pub fn end(&self) -> bool {
        self.request_end(EndKind::Whole);
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            if self.poll_end() == EndPoll::Ended {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// A command in a run as another kernel left it at
/// `<root>/runs/unit-*/process-*`, beside this kernel's own cgroup in the one
/// both were started in: `chariox-<pid>` is an earlier life of this kernel
/// (a restart), any other name a cgroup that is not this kernel's.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub struct OtherKernelRun {
    root: std::path::PathBuf,
    pub path: std::path::PathBuf,
    pub child: std::process::Child,
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
impl OtherKernelRun {
    pub fn spawn(root: &str, mut command: std::process::Command) -> Self {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;
        let root = crate::runtime::containment::root()
            .unwrap()
            .parent()
            .unwrap()
            .join(root);
        let path = root
            .join("runs")
            .join(format!("unit-{:x}", rand::random::<u64>()))
            .join(format!("process-{:x}", rand::random::<u64>()));
        std::fs::create_dir_all(&path).unwrap();
        let procs = std::fs::OpenOptions::new()
            .write(true)
            .open(path.join("cgroup.procs"))
            .unwrap();
        let fd = procs.as_raw_fd();
        // SAFETY: one write on a descriptor this function keeps open through the spawn.
        unsafe {
            command.pre_exec(move || {
                if libc::write(fd, b"0".as_ptr().cast(), 1) == 1 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            })
        };
        let child = command.spawn().unwrap();
        Self { root, path, child }
    }

    /// Whether a process of the run still runs.
    pub fn populated(&self) -> bool {
        Self::populated_at(&self.path)
    }

    /// Whether a process of the run at `path` still runs.
    pub fn populated_at(path: &std::path::Path) -> bool {
        cgroup::populated(path)
    }
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
impl Drop for OtherKernelRun {
    fn drop(&mut self) {
        // Only this test's own cgroup and child.
        let _ = std::fs::write(self.path.join("cgroup.kill"), "1");
        let _ = self.child.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while self.populated() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let unit = self.path.parent().unwrap().to_path_buf();
        for directory in [&self.path, &unit, &self.root.join("runs"), &self.root] {
            let _ = std::fs::remove_dir(directory);
        }
    }
}

pub struct PreparedDomain {
    unit: String,
    /// The owner-set hard cap; without one only the shared ceiling applies.
    cap: Option<u64>,
    pool: Arc<pool::Pool>,
    /// The run's record and cgroup; none only for a test's watchdog or a
    /// handed-over process the previous program started outside one.
    #[cfg(target_os = "linux")]
    record: Option<Arc<RunRecord>>,
    #[cfg(target_os = "macos")]
    record: Arc<RunRecord>,
    /// For a process the previous program started (hot reload).
    #[cfg(target_os = "macos")]
    adopted: bool,
    /// Without a cgroup, what every process of the workload inherits, so a
    /// job that detached from its parent is still found.
    #[cfg(unix)]
    marker: Option<String>,
    /// Who launched what, as the watch's first sample finds it: an agent's
    /// unless the workload is an adopted terminal.
    submissions: Submissions,
}

impl PreparedDomain {
    /// `unit` names whose accounting unit the workload joins: everything one
    /// owner started shares one fair share and any owner-set cap, however
    /// often it restarted. Refused when the kernel has no cgroup of its own.
    pub fn new(unit: &str) -> std::io::Result<Self> {
        Self::in_pool(unit, Self::configured_cap()?, pool::Pool::shared())
    }

    fn configured_cap() -> std::io::Result<Option<u64>> {
        configured_cap(
            std::env::var("CHARIOX_PROCESS_MEMORY_LIMIT_MIB")
                .ok()
                .as_deref(),
        )
    }

    fn in_pool(unit: &str, cap: Option<u64>, pool: Arc<pool::Pool>) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        let record = {
            let mut last_error = None;
            let mut created = None;
            for _ in 0..2 {
                let budget = pool.budget()?;
                match cgroup::Domain::create(&budget, unit) {
                    Ok(domain) => {
                        created = Some(Arc::new(RunRecord::new(domain)));
                        break;
                    }
                    Err(error) => {
                        last_error = Some(error);
                        if budget.exists() {
                            break;
                        }
                    }
                }
            }
            Some(created.ok_or_else(|| {
                last_error.unwrap_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
            })?)
        };
        Ok(Self {
            unit: unit.to_string(),
            cap,
            pool,
            #[cfg(target_os = "linux")]
            record,
            #[cfg(target_os = "macos")]
            record: Arc::new(RunRecord::new()),
            #[cfg(target_os = "macos")]
            adopted: false,
            // Only Linux has cgroups to tell a workload's processes by.
            #[cfg(target_os = "linux")]
            marker: None,
            #[cfg(all(unix, not(target_os = "linux")))]
            marker: Some(sampling::new_marker()),
            submissions: Submissions::new(true),
        })
    }

    /// The portable resident-memory watchdog, whatever the host's cgroups allow.
    #[cfg(any(test, feature = "test-support"))]
    fn watchdog(unit: &str, cap: Option<u64>, pool: Arc<pool::Pool>) -> Self {
        Self {
            unit: unit.to_string(),
            cap,
            pool,
            #[cfg(target_os = "linux")]
            record: None,
            #[cfg(target_os = "macos")]
            record: Arc::new(RunRecord::new()),
            #[cfg(target_os = "macos")]
            adopted: false,
            #[cfg(unix)]
            marker: Some(sampling::new_marker()),
            submissions: Submissions::new(true),
        }
    }

    /// For a child the previous kernel program started (hot reload): this
    /// program owns its run from here, by the run's path, and can stop it. It
    /// joins its owner's unit. A child the previous program started outside
    /// this kernel's runs is watched by its resident memory instead.
    pub fn adopted(unit: &str, previous: Option<&std::path::Path>) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let pool = pool::Pool::shared();
            let cgroup = match previous {
                Some(previous) => {
                    cgroup::Domain::adopt(&pool.budget()?, unit, previous).and_then(Result::ok)
                }
                None => None,
            };
            if cgroup.is_none() {
                crate::logging::warn_with_fields(
                    "process_resources.handover",
                    "a handed-over process runs outside this kernel's runs; watching its resident memory instead",
                    serde_json::json!({"unit": unit}),
                );
            }
            Ok(Self {
                unit: unit.to_string(),
                cap: Self::configured_cap()?,
                pool,
                record: cgroup.map(|domain| Arc::new(RunRecord::new(domain))),
                marker: None,
                submissions: Submissions::new(true),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = previous;
            #[cfg(target_os = "macos")]
            return Ok(Self {
                adopted: true,
                ..Self::new(unit)?
            });
            #[cfg(not(target_os = "macos"))]
            Self::new(unit)
        }
    }

    /// The commands keep the owners the previous program found for them, from
    /// the watch's first sample.
    pub fn launched_by(mut self, submissions: Submissions) -> Self {
        self.submissions = submissions;
        self
    }

    /// A domain without a cgroup, for tests that only need the launch shape:
    /// an unstarted cgroup domain ends its processes when dropped.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests() -> Self {
        Self::watchdog("test", None, pool::Pool::shared())
    }

    /// `command`, joined to the workload's run when it has one, as a test
    /// spawns it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn joined(&self, mut command: std::process::Command) -> std::process::Command {
        #[cfg(unix)]
        if let Ok(run) = self.run() {
            run.join(&mut command);
        }
        command
    }

    /// The run the workload's processes join at spawn.
    pub fn run(&self) -> std::io::Result<Run> {
        #[cfg(target_os = "linux")]
        return self
            .record
            .clone()
            .map(Run)
            .ok_or_else(|| std::io::Error::other(crate::runtime::containment::REFUSAL));
        #[cfg(target_os = "macos")]
        return Ok(Run(self.record.clone()));
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        Ok(Run(Arc::new(RunRecord::new())))
    }

    /// The run's cgroup, which the memory watch reads and holds.
    #[cfg(target_os = "linux")]
    fn cgroup(&self) -> Option<&Arc<cgroup::Domain>> {
        self.record.as_ref().map(|record| &record.domain)
    }

    /// The workload's command. A run's cgroup is joined at spawn (`Run`);
    /// without one, a wrapping shell exports the marker every process of the
    /// workload inherits. Positional arguments preserve the original argv
    /// without quoting.
    pub fn command(&self, program: String, args: Vec<String>) -> (String, Vec<String>) {
        #[cfg(unix)]
        if let Some(marker) = &self.marker {
            let mut wrapped = vec![
                "-c".into(),
                format!("export {}; exec \"$@\"", sampling::marker_entry(marker)),
                "chariox-resource-domain".into(),
                program,
            ];
            wrapped.extend(args);
            return ("/bin/sh".into(), wrapped);
        }
        (program, args)
    }

    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn cgroup_path(&self) -> Option<std::path::PathBuf> {
        self.record
            .as_ref()
            .map(|record| record.domain.path().to_path_buf())
    }

    pub fn start(self, pid: u32) -> std::io::Result<ProcessDomain> {
        if pid <= 1 || pid > i32::MAX as u32 {
            return Err(std::io::Error::other(
                "resource domain requires an owned child PID",
            ));
        }
        sampling::ensure_available(pid)?;
        // A handed-over leader is still this program's unreaped child, so on
        // macOS its PID still names its run's group: the run's end, a Stop
        // and the stop deadline reach that group again.
        #[cfg(target_os = "macos")]
        if self.adopted {
            self.record.group.record(pid);
        }
        self.watch(sampling::ProcessTree::new(pid), None)
    }

    /// Watches `tree` as the watch of `listing`'s owner: a released workload
    /// whose previous program handed it over. It is listed, counted and
    /// stoppable again, and ends with its last process.
    fn start_released(
        self,
        tree: sampling::ProcessTree,
        listing: projection::Listing,
    ) -> std::io::Result<()> {
        sampling::ensure_available(tree.root())?;
        let domain = self.watch(tree, Some(listing))?;
        // The watch owns itself from here, as for any released workload.
        drop(domain);
        Ok(())
    }

    fn watch(
        self,
        mut tree: sampling::ProcessTree,
        listing: Option<projection::Listing>,
    ) -> std::io::Result<ProcessDomain> {
        let root = tree.root();
        #[cfg(target_os = "linux")]
        let own_cgroup = self.cgroup().cloned();
        let run = self.run().ok();
        #[cfg(target_os = "linux")]
        if let Some(group) = own_cgroup.as_ref() {
            tree.set_cgroup(group.clone());
        }
        #[cfg(unix)]
        if let Some(marker) = &self.marker {
            tree.set_marker(marker);
        }
        #[cfg(target_os = "linux")]
        let in_cgroup = own_cgroup
            .as_ref()
            .is_some_and(|group| group.accounts_memory());
        #[cfg(not(target_os = "linux"))]
        let in_cgroup = false;
        #[cfg(target_os = "linux")]
        let cgroup = own_cgroup.as_ref().map(|group| group.path().to_path_buf());
        #[cfg(target_os = "linux")]
        let oom_baseline = cgroup.as_deref().map_or(0, cgroup::oom_kills);
        #[cfg(not(target_os = "linux"))]
        let cgroup = None;
        let handed_over = listing.is_some();
        // Preserve the inherited listing before admitting the first client;
        // the asynchronous worker may not have reached its first tick yet.
        let samples = if handed_over {
            tree.sample().unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "process_resources.handover",
                    "inherited process observation unavailable; retaining ownership until sampling recovers",
                    serde_json::json!({"pid": root, "error": error.to_string()}),
                );
                Vec::new()
            })
        } else {
            Vec::new()
        };
        let owned = handed_over.then(|| tree.owned());
        let state = Arc::new(Mutex::new(Observation {
            samples,
            owned,
            unit: self.unit.clone(),
            cap: self.cap,
            in_cgroup,
            cgroup,
            #[cfg(target_os = "linux")]
            oom_baseline,
            listed: listing,
            released: handed_over,
            root,
            submissions: self.submissions,
            ..Observation::default()
        }));
        self.pool.join(&state);
        let watched = state.clone();
        let (stop, stopped) = mpsc::channel();
        state.lock().unwrap_or_else(|e| e.into_inner()).control = Some(stop.clone());
        let mut released = handed_over;
        let mut leftover: Option<Arc<PendingEnd>> = None;
        // OOM kills of the owner's unit already told, so each is told once.
        #[cfg(target_os = "linux")]
        let mut oom_seen = oom_baseline;
        // When the monitor last said it is waiting for the kernel's resources.
        let mut short_logged: Option<std::time::Instant> = None;
        // Per command: process-table time, resident and written bytes, and
        // their growth per second.
        let mut previous = std::collections::BTreeMap::<u32, Rates>::new();
        // Resident bytes of each process at the last sample, and when.
        let mut last_resident = (0u64, std::collections::BTreeMap::<u32, u64>::new());
        // Cumulative CPU time (ms) of each process at the last sample, and when (Linux).
        let mut last_cpu = (0u64, std::collections::BTreeMap::<u32, u64>::new());
        let mut write_growth_cache =
            std::collections::BTreeMap::<u32, disk_use::WriteGrowth>::new();
        // Per command: its written bytes over the last two seconds.
        let mut write_windows =
            std::collections::BTreeMap::<u32, std::collections::VecDeque<(u64, u64)>>::new();
        // Per command: its growth over the last minute while it ran.
        let mut windows = std::collections::BTreeMap::<u32, growth_window::Window>::new();
        // Per command: when one of its processes last ran.
        let mut still = still::Watch::default();
        // Consecutive steady ticks without growth, pressure, holds, or control activity.
        let mut quiet_ticks = 0u8;
        let worker = std::thread::Builder::new()
            .name("chariox-process-resources".into())
            .spawn(move || 'watch: loop {
                let open_tools_active = !watched
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .calls.open
                    .is_empty();
                let sample_result = if quiet_ticks >= IDLE_BACKOFF_TICKS && !open_tools_active {
                    tree.sample_idle()
                } else {
                    tree.sample()
                };
                let (ended, tick_interval) = match sample_result {
                    Ok(samples) => {
                // A job that left soon after its parent may not be observed yet;
                // its cgroup still holds it, and ending the watch would kill it.
                // Without one, only a fresh process table can tell.
                #[cfg(target_os = "linux")]
                let ended = released
                    && samples.is_empty()
                    && match own_cgroup.as_ref() {
                        Some(group) => match group.pids() {
                            Ok(pids) => pids.is_empty(),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                tree.left_nothing_running()
                            }
                            Err(_) => false,
                        },
                        None => tree.left_nothing_running(),
                    };
                #[cfg(all(unix, not(target_os = "linux")))]
                let ended = released && samples.is_empty() && tree.left_nothing_running();
                #[cfg(not(unix))]
                let ended = released && samples.is_empty();
                #[cfg(target_os = "linux")]
                let mut oom_killed = false;
                #[cfg(not(target_os = "linux"))]
                let oom_killed = false;
                #[cfg(target_os = "linux")]
                if let Some(kill) = oom_kills_since(&watched, &mut oom_seen) {
                    oom_killed = true;
                    waits::push_kill(waits::ScopeKill {
                        keys: keys_of(&watched),
                        reason: kill.0.notice(),
                        total: kill.1,
                    });
                }
                // Rates use the process table's own time: watches share a
                // cached table, so a tick can see the same table again.
                let sampled_at = samples.iter().map(|p| p.sampled_at_ms).max().unwrap_or(0);
                let deleted = samples
                    .iter()
                    .map(|sample| (sample.pid, sample.deleted_open_bytes))
                    .collect::<std::collections::BTreeMap<_, _>>();
                let written = samples
                    .iter()
                    .map(|sample| (sample.pid, sample.disk_written_bytes.unwrap_or(0)))
                    .collect::<std::collections::BTreeMap<_, _>>();
                let mut disk_writes = std::collections::BTreeMap::new();
                // A stopped command measures no growth: its minute is what it
                // grew while it ran.
                let stopped = watched
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .admission
                    .iter()
                    .filter(|(_, entry)| entry.wait.is_some())
                    .map(|(pid, _)| *pid)
                    .collect::<std::collections::BTreeSet<_>>();
                let stands_still = still.due(sampled_at).then(|| {
                    let (calls, mut matched, untold) = {
                        let state = watched.lock().unwrap_or_else(|e| e.into_inner());
                        let calls = state.provider.then(|| state.calls.clone());
                        (calls, state.matched.clone(), !state.untold.is_empty())
                    };
                    let mut groups = match calls.as_ref() {
                        Some(calls) => tree.provider_commands(calls, &samples, &mut matched),
                        None => tree.whole_commands(&samples),
                    };
                    if untold {
                        for (top, pids) in tree.whole_commands(&samples) {
                            groups.entry(top).or_insert(pids);
                        }
                    }
                    for pid in background::pids_for_tree(&tree) {
                        if !tree.in_harness(pid) {
                            groups.entry(pid).or_insert_with(|| tree.command_subtree(pid));
                        }
                    }
                    (calls, matched, still.look(groups, &samples, sampled_at, still::ran))
                });
                let commands = tree
                    .commands(&samples)
                    .into_iter()
                    .map(|(pid, (resident, pids))| {
                        let writes = pids.iter().filter_map(|pid| written.get(pid)).sum();
                        let rate = |now: u64, before: u64, at: u64, rate: u64| {
                            (now.saturating_sub(before).saturating_mul(1000) / (sampled_at - at))
                                .max(rate / 2)
                        };
                        // A runaway slowed by the pressure brake is still the
                        // runaway: its rate decays by half per new sample.
                        let (growth, write_growth) = match previous.get(&pid) {
                            Some(before) if sampled_at.saturating_sub(before.at) >= RATE_MIN_MS => {
                                (
                                    rate(resident, before.resident, before.at, before.growth),
                                    rate(writes, before.writes, before.at, before.write_growth),
                                )
                            }
                            Some(before) => (before.growth, before.write_growth),
                            None => (inherited_growth(&samples, &pids, &last_resident, sampled_at), 0),
                        };
                        let measured = match previous.get(&pid) {
                            Some(before) if sampled_at.saturating_sub(before.at) >= RATE_MIN_MS => {
                                Some(
                                    resident.saturating_sub(before.resident).saturating_mul(1000)
                                        / (sampled_at - before.at),
                                )
                            }
                            Some(_) => None,
                            None => Some(growth),
                        };
                        // Keep the job's window when its wrapping shell
                        // becomes a launcher and the job gets its own boundary.
                        let effective = tree.effective(pid, &samples);
                        let window = windows.entry(effective).or_default();
                        if let Some(measured) = measured.filter(|_| !stopped.contains(&pid)) {
                            window.record(sampled_at, measured);
                        }
                        let steady_growth = window.typical().unwrap_or(growth);
                        let measured_growth = measured.unwrap_or_else(|| {
                            previous.get(&pid).map_or(0, |before| before.measured_growth)
                        });
                        let write_rate = write_rate(write_windows.entry(pid).or_default(), sampled_at, writes);
                        // Only a writing command's descriptors are worth reading; its
                        // cache, with the volume it last sent output to, lives as
                        // long as the command.
                        if write_growth >= admission::GROWING {
                            let volumes = write_growth_cache.entry(pid).or_default().sample(&pids, sampled_at);
                            disk_writes.insert(pid, volumes);
                        }
                        pool::CommandUse {
                            pid,
                            deleted_open: pids
                                .iter()
                                .filter_map(|pid| deleted.get(pid))
                                .sum(),
                            group: process_group(pid),
                            resident,
                            growth,
                            steady_growth,
                            measured_growth,
                            writes,
                            write_growth,
                            write_rate,
                            effective,
                            root: tree.in_harness(pid),
                        }
                    })
                    .collect::<Vec<_>>();
                write_growth_cache.retain(|pid, _| commands.iter().any(|command| command.pid == *pid));
                write_windows.retain(|pid, _| commands.iter().any(|command| command.pid == *pid));
                windows.retain(|pid, _| commands.iter().any(|command| command.effective == *pid));
                let same_processes = !samples.is_empty()
                    && samples.len() == last_resident.1.len()
                    && samples.iter().all(|sample| {
                        last_resident.1.get(&sample.pid).is_some_and(|before| {
                            sample.resident_set_bytes.abs_diff(*before) < IDLE_RESIDENT_DELTA
                        })
                    });
                let commands_quiet = !commands.is_empty()
                    && commands.iter().all(|command| {
                        command.growth < admission::GROWING
                            && command.measured_growth < admission::GROWING
                            && command.write_growth < admission::GROWING
                            && command.write_rate < admission::GROWING
                            && previous.get(&command.pid).is_some_and(|before| {
                                command.writes.abs_diff(before.writes) < IDLE_WRITE_DELTA
                            })
                    });
                let cpu_elapsed_ms = sampled_at.saturating_sub(last_cpu.0);
                let cpu_quiet = samples.iter().all(|sample| {
                    if let Some(now_cpu_ms) = tree.cpu_time_ms(sample.pid) {
                        if cpu_elapsed_ms < RATE_MIN_MS {
                            return true;
                        }
                        let Some(&before_cpu_ms) = last_cpu.1.get(&sample.pid) else {
                            return false;
                        };
                        let millicores = now_cpu_ms
                            .saturating_sub(before_cpu_ms)
                            .saturating_mul(1000)
                            / cpu_elapsed_ms;
                        millicores < IDLE_CPU_MILLICORES
                    } else {
                        sample.cpu_millis < IDLE_CPU_MILLICORES
                    }
                });
                let tick_steady = !released
                    && leftover.is_none()
                    && !oom_killed
                    && stopped.is_empty()
                    && disk_writes.is_empty()
                    && same_processes
                    && commands_quiet
                    && cpu_quiet;
                if sampled_at.saturating_sub(last_resident.0) >= RATE_MIN_MS
                    || last_resident.0 == 0
                {
                    last_resident = (
                        sampled_at,
                        samples
                            .iter()
                            .map(|sample| (sample.pid, sample.resident_set_bytes))
                            .collect(),
                    );
                }
                if sampled_at.saturating_sub(last_cpu.0) >= RATE_MIN_MS || last_cpu.0 == 0 {
                    last_cpu = (
                        sampled_at,
                        samples
                            .iter()
                            .filter_map(|sample| {
                                tree.cpu_time_ms(sample.pid)
                                    .map(|cpu_ms| (sample.pid, cpu_ms))
                            })
                            .collect(),
                    );
                }
                previous = commands
                    .iter()
                    .map(|command| {
                        let rates = previous
                            .get(&command.pid)
                            .filter(|before| sampled_at.saturating_sub(before.at) < RATE_MIN_MS)
                            .copied()
                            .unwrap_or(Rates {
                                at: sampled_at,
                                resident: command.resident,
                                growth: command.growth,
                                measured_growth: command.measured_growth,
                                writes: command.writes,
                                write_growth: command.write_growth,
                            });
                        (command.pid, rates)
                    })
                    .collect();
                {
                    let mut observation = watched.lock().unwrap_or_else(|e| e.into_inner());
                    // A workload that ended while held leaves no hold behind.
                    observation
                        .frozen
                        .retain(|pid, _| samples.iter().any(|sample| sample.pid == *pid));
                    observation
                        .exempt
                        .retain(|pid| samples.iter().any(|sample| sample.pid == *pid));
                    observation.samples = samples;
                    observation.commands = commands;
                    if let Some((calls, matched, stands_still)) = stands_still {
                        if calls.as_ref() == observation.provider.then_some(&observation.calls) {
                            observation.matched = matched;
                            observation.still = stands_still;
                        }
                    }
                    observation.disk_writes = disk_writes;
                    observation.owned = Some(tree.owned());
                }
                #[cfg(target_os = "linux")]
                let unit_charged = own_cgroup.as_ref().and_then(|group| group.unit_charged());
                #[cfg(not(target_os = "linux"))]
                let unit_charged = None;
                self.pool.enforce(&watched, unit_charged);
                        {
                            let protection = self.pool.protection();
                            drop(admission::release_unprotected(std::slice::from_ref(&watched), protection.memory, true, protection.disk));
                            admit(&tree, &watched);
                        }
                        let (holds_idle, has_open_tools) = {
                            let mut observation = watched.lock().unwrap_or_else(|e| e.into_inner());
                            let line_active = observation
                                .submissions
                                .line_active(std::time::Instant::now());
                            let open_tools = !observation.calls.open.is_empty();
                            (
                                !line_active
                                    && observation.frozen.is_empty()
                                    && observation
                                        .admission
                                        .values()
                                        .all(|entry| entry.wait.is_none()),
                                open_tools,
                            )
                        };
                        if tick_steady && holds_idle && !self.pool.is_busy_for_idle_backoff() {
                            quiet_ticks = quiet_ticks
                                .saturating_add(1)
                                .min(IDLE_BACKOFF_TICKS + IDLE_MAX_BACKOFF_SHIFT);
                        } else {
                            quiet_ticks = 0;
                        }
                        let max_interval = if has_open_tools {
                            OPEN_TOOL_MAX_INTERVAL
                        } else {
                            IDLE_MAX_INTERVAL
                        };
                        (ended, watch_interval_capped(quiet_ticks, max_interval))
                    }
                    // The kernel is short of descriptors or memory for a
                    // moment, which says nothing of the tree: leave it and
                    // what was last sampled alone, and read again next tick.
                    Err(sampling::SamplingError::Short(errno)) => {
                        quiet_ticks = 0;
                        if short_logged.is_none_or(|at| at.elapsed() >= SHORT_LOG_INTERVAL) {
                            short_logged = Some(std::time::Instant::now());
                            crate::logging::warn_with_fields(
                                "process_resources.monitor",
                                "process resource sampling is waiting for the kernel to get descriptors or memory back",
                                serde_json::json!({"pid": root, "errno": errno}),
                            );
                        }
                        (false, INTERVAL)
                    }
                    // The sampler has just resumed: keep the current quiet
                    // streak so a non-cgroup watch collects the fresh table on
                    // the next short tick instead of resetting its idle backoff.
                    Err(sampling::SamplingError::Pending) => (false, INTERVAL),
                    // A signal ended `ps` (a hot reload ends the children the
                    // kernel leaves behind while a sample runs): the same.
                    #[cfg(not(target_os = "linux"))]
                    Err(sampling::SamplingError::Ended) => {
                        quiet_ticks = 0;
                        (false, INTERVAL)
                    }
                    // A busy host answers late; the tree is as it was.
                    #[cfg(not(target_os = "linux"))]
                    Err(sampling::SamplingError::TimedOut) => {
                        quiet_ticks = 0;
                        (false, INTERVAL)
                    }
                    Err(error) => {
                        crate::logging::error_with_fields(
                            "process_resources.monitor",
                            "process resource sampling failed; stopping its owned tree",
                            serde_json::json!({"pid": root, "error": error.to_string()}),
                        );
                        tree.terminate();
                        break;
                    }
                };
                // An end its owner left unfinished goes one step further on
                // each tick, and its leader is reaped once the record allows.
                if leftover.as_ref().is_some_and(PendingEnd::step) {
                    leftover = None;
                }
                if ended && leftover.is_none() {
                    break;
                }
                // Keep the normal sampling cadence when handling control
                // commands (e.g. Apply resuming a paused command) so a
                // millisecond-later sample cannot spike measured_growth.
                let sample_done = std::time::Instant::now();
                let mut next_sample = sample_done + tick_interval;
                loop {
                    let remaining =
                        next_sample.saturating_duration_since(std::time::Instant::now());
                    match stopped.recv_timeout(remaining) {
                        #[cfg(any(test, feature = "test-support"))]
                        Ok(WatchCommand::PauseSampling { reply, resume }) => {
                            quiet_ticks = 0;
                            let _ = reply.send(Ok(Vec::new()));
                            let _ = resume.recv();
                            break;
                        }
                        Ok(WatchCommand::Release) => {
                            quiet_ticks = 0;
                            next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                            released = true;
                        }
                        Ok(WatchCommand::FinishEnd(left)) => {
                            quiet_ticks = 0;
                            next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                            released = true;
                            leftover = Some(left);
                        }
                    Ok(WatchCommand::MemoryStop {
                        pid,
                        limit_bytes,
                        notice,
                    }) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                        let protection = self.pool.protection();
                        if !protection.memory { continue; }
                        if tree.is_root(pid) {
                            // The workload itself is the command: its owner
                            // reports the typed memory outcome.
                            watched
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .memory_stop = Some(MemoryStop {
                                limit_bytes,
                                notice,
                            });
                            #[cfg(target_os = "linux")]
                            if let Some(group) = own_cgroup.as_ref() {
                                group.terminate();
                            }
                        } else {
                            announce(pid, &notice);
                            tell_stopped(&watched, pid, notice, WaitReason::Memory);
                        }
                        tree.kill(pid);
                    }
                    Ok(WatchCommand::DiskStop { pid, notice }) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                        let protection = self.pool.protection();
                        if !protection.disk { continue; }
                        announce(pid, &notice);
                        tell_stopped(&watched, pid, notice, WaitReason::Disk);
                        tree.kill(pid);
                    }
                    Ok(WatchCommand::Stop { process_id, reply }) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                        let result = tree.stop(
                            process_id.as_deref(),
                            || {
                                watched
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .outside_ended = true;
                            },
                            || {
                                #[cfg(target_os = "linux")]
                                if let Some(group) = own_cgroup.as_ref() {
                                    group.terminate();
                                }
                            },
                        );
                        let _ = reply.send(result);
                    }
                    Ok(WatchCommand::StartNow { process_id, reply }) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                        // A workload memory exhaustion froze: its owner starts it again by hand.
                        let frozen_root = {
                            let observation = watched.lock().unwrap_or_else(|e| e.into_inner());
                            observation
                                .samples
                                .iter()
                                .find(|sample| sample.process_id == process_id)
                                .map(|sample| sample.pid)
                                .filter(|pid| observation.frozen.contains_key(pid))
                        };
                        if let Some(pid) = frozen_root {
                            let gate = self.pool.hold_gate();
                            #[cfg(target_os = "linux")]
                            let by_cgroup = own_cgroup.as_ref().is_some_and(|group| group.freeze(false));
                            #[cfg(not(target_os = "linux"))]
                            let by_cgroup = false;
                            if !by_cgroup {
                                #[cfg(unix)]
                                tree.signal_workload(libc::SIGCONT);
                            }
                            {
                                let mut observation = watched.lock().unwrap_or_else(|e| e.into_inner());
                                observation.frozen.remove(&pid);
                                observation.exempt.insert(pid);
                            }
                            drop(gate);
                            pool::Pool::tell(
                                &watched,
                                pid,
                                "chariox: this process was started again by hand and will not be held for memory again.\n".into(),
                                waits::ExhaustionStep::Resumed,
                            );
                            let _ = reply.send(Ok(vec![process_id]));
                            continue;
                        }
                        let started = tree.command_of(&process_id).is_some_and(|command| {
                            watched
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .admission
                                .get_mut(&command)
                                .is_some_and(admission::Entry::force)
                        });
                        {
                            let protection = self.pool.protection();
                            drop(admission::release_unprotected(std::slice::from_ref(&watched), protection.memory, true, protection.disk));
                            admit(&tree, &watched);
                        }
                        let _ = reply.send(if started {
                            Ok(vec![process_id])
                        } else {
                            Err("the process is not waiting; refresh Health".into())
                        });
                    }
                    Ok(WatchCommand::ExhaustFreeze { pid, freeze, command, message }) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                        // Holding or letting go of a workload and a hot reload's release of
                        // every hold exclude each other: a hold either completes (and is
                        // recorded) before the release looks, or sees the handover and is dropped.
                        let gate = self.pool.hold_gate();
                        if freeze && self.pool.handing_over() {
                            continue;
                        }
                        let held = {
                            #[cfg(target_os = "linux")]
                            let by_cgroup = own_cgroup.as_ref().is_some_and(|group| group.freeze(freeze));
                            #[cfg(not(target_os = "linux"))]
                            let by_cgroup = false;
                            by_cgroup || {
                                #[cfg(unix)]
                                tree.signal_workload(if freeze { libc::SIGSTOP } else { libc::SIGCONT });
                                cfg!(unix)
                            }
                        };
                        {
                            let mut observation = watched.lock().unwrap_or_else(|e| e.into_inner());
                            if freeze && held {
                                observation
                                    .frozen
                                    .insert(pid, (crate::session::unix_epoch_ms(), command.clone()));
                            } else {
                                observation.frozen.remove(&pid);
                            }
                        }
                        drop(gate);
                        if held {
                            let step = if freeze {
                                waits::ExhaustionStep::Paused
                            } else {
                                waits::ExhaustionStep::Resumed
                            };
                            pool::Pool::tell(&watched, pid, message, step);
                        }
                    }
                    Ok(WatchCommand::Apply) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(std::time::Instant::now() + INTERVAL);
                        let protection = self.pool.protection();
                        drop(admission::release_unprotected(std::slice::from_ref(&watched), protection.memory, true, protection.disk));
                        admit(&tree, &watched);
                    }
                    Ok(WatchCommand::Wake) => {
                        quiet_ticks = 0;
                        next_sample = next_sample.min(sample_done + INTERVAL);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    _ => {
                        tree.terminate();
                        break 'watch;
                    }
                    }
                }
            })?;
        if handed_over {
            registry().lock().unwrap_or_else(|e| e.into_inner()).insert(
                format!("released-{:032x}", rand::random::<u128>()),
                Arc::downgrade(&state),
            );
        }
        Ok(ProcessDomain {
            run,
            state,
            stop,
            worker: Some(worker),
            released: handed_over,
            started: control::domain_started(),
        })
    }
}

/// Process-table time, resident and written bytes of one command, and their
/// growth per second.
#[derive(Clone, Copy)]
struct Rates {
    at: u64,
    resident: u64,
    growth: u64,
    measured_growth: u64,
    writes: u64,
    write_growth: u64,
}

/// Bytes per second a command wrote over the last two seconds (`at` in ms),
/// from its running total of written bytes. A command younger than that
/// counts the time before it as idle: one early burst of a writer that writes
/// in bursts is not a rate, while a runaway's estimate doubles every sample.
fn write_rate(window: &mut std::collections::VecDeque<(u64, u64)>, at: u64, writes: u64) -> u64 {
    const WINDOW_MS: u64 = 2000;
    if window.back().is_none_or(|(last, _)| at > *last) {
        window.push_back((at, writes));
    }
    // Keep one sample at or before the window's start to measure from.
    while window.len() > 2
        && window
            .get(1)
            .is_some_and(|(seen, _)| at.saturating_sub(*seen) >= WINDOW_MS)
    {
        window.pop_front();
    }
    match (window.front(), window.back()) {
        (Some((from, before)), Some((to, now))) if to > from => {
            now.saturating_sub(*before).saturating_mul(1000) / (to - from).max(WINDOW_MS)
        }
        _ => 0,
    }
}

/// Growth per second of a command seen for the first time. Its processes
/// were part of another command until now (a shell that started them and
/// ended), so what they gained since the last sample is its growth: without
/// it a grower reads as idle and cannot be paused in the pass that finds the
/// pool full.
fn inherited_growth(
    samples: &[ProcessSample],
    pids: &[u32],
    (at, resident): &(u64, std::collections::BTreeMap<u32, u64>),
    sampled_at: u64,
) -> u64 {
    if sampled_at.saturating_sub(*at) < RATE_MIN_MS {
        return 0;
    }
    let (now, before) = samples
        .iter()
        .filter(|sample| pids.contains(&sample.pid))
        .filter_map(|sample| Some((sample.resident_set_bytes, *resident.get(&sample.pid)?)))
        .fold((0u64, 0u64), |(now, before), (n, b)| (now + n, before + b));
    now.saturating_sub(before).saturating_mul(1000) / (sampled_at - *at)
}

/// Applies admission's decisions: a waiting command's subtree is stopped
/// (again each tick, so what it started meanwhile stops too); one that may run
/// continues.
fn admit(tree: &sampling::ProcessTree, watched: &Arc<Mutex<Observation>>) {
    let now = crate::session::unix_epoch_ms();
    let (signals, changes) = {
        let mut observation = watched.lock().unwrap_or_else(|e| e.into_inner());
        let observation = &mut *observation;
        let mut signals = Vec::new();
        let mut changes = Vec::new();
        for (command, entry) in &mut observation.admission {
            let waiting = entry.wait.is_some();
            if waiting || entry.stopped {
                signals.push((*command, waiting));
            }
            let change = match (waiting, entry.stopped) {
                (true, false) => Some(match &entry.exhaustion {
                    Some(note) => waits::WaitChange::Exhaustion {
                        step: waits::ExhaustionStep::Paused,
                        message: note.paused.clone(),
                    },
                    None => waits::WaitChange::Began,
                }),
                (false, true) => Some(match &entry.exhaustion {
                    Some(note) => waits::WaitChange::Exhaustion {
                        step: waits::ExhaustionStep::Resumed,
                        message: note.resumed.clone(),
                    },
                    None => waits::WaitChange::Resumed {
                        waited_ms: now.saturating_sub(entry.since_ms),
                    },
                }),
                _ => None,
            };
            if let Some(change) = change {
                let process_id = observation
                    .samples
                    .iter()
                    .find(|sample| sample.pid == *command)
                    .map(|sample| sample.process_id.clone());
                changes.push((*command, process_id, change, projection::state_of(entry)));
            }
        }
        (signals, changes)
    };
    #[cfg(not(unix))]
    let _ = tree;
    for (command, waiting) in signals {
        #[cfg(unix)]
        tree.signal(
            command,
            if waiting {
                libc::SIGSTOP
            } else {
                libc::SIGCONT
            },
        );
        let mut observation = watched.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = observation.admission.get_mut(&command) {
            if waiting {
                entry.stopped = true;
            } else {
                entry.continued();
                entry.exhaustion = None;
            }
        }
    }
    for (command, process_id, change, state) in changes {
        let line = match &change {
            waits::WaitChange::Began => waits::began_line(&state),
            waits::WaitChange::Resumed { waited_ms } => Some(waits::resumed_line(*waited_ms)),
            waits::WaitChange::Stopped { .. } => None,
            waits::WaitChange::Exhaustion { message, .. } => Some(message.clone()),
        };
        crate::logging::info_with_fields(
            "process_resources.admission_wait",
            match &change {
                waits::WaitChange::Began => "a command began to wait",
                waits::WaitChange::Resumed { .. } => "a waiting command continues",
                waits::WaitChange::Stopped { .. } => "a waiting command was ended",
                waits::WaitChange::Exhaustion { .. } => "memory exhaustion acted on a command",
            },
            serde_json::json!({"pid": command, "state": format!("{state:?}"),
            "waited_ms": match &change {
                waits::WaitChange::Resumed { waited_ms } => *waited_ms,
                _ => 0,
            }}),
        );
        if let Some(line) = line {
            announce(command, &line);
        }
        if let Some(process_id) = process_id {
            waits::push(waits::WaitEvent {
                keys: keys_of(watched),
                process_id,
                change,
                state,
                owner: listed_owner(watched),
            });
        }
    }
}

/// The unit's OOM kills since `seen` (and its total), or none; `seen` moves up.
#[cfg(target_os = "linux")]
fn oom_kills_since(watched: &Arc<Mutex<Observation>>, seen: &mut u64) -> Option<(OomKill, u64)> {
    let (path, baseline) = {
        let observation = watched.lock().unwrap_or_else(|e| e.into_inner());
        (observation.cgroup.clone()?, *seen)
    };
    let total = cgroup::oom_kills(&path);
    let kill = cgroup::oom_kill(&path, baseline)?;
    *seen = total;
    Some((kill, total))
}

/// The room hears that the pool ended the command at `pid`, and why.
fn tell_stopped(watched: &Arc<Mutex<Observation>>, pid: u32, notice: String, resource: WaitReason) {
    let (process_id, state, command) = {
        let observation = watched.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sample) = observation.samples.iter().find(|sample| sample.pid == pid) else {
            return;
        };
        let entry = observation.admission.get(&pid);
        (
            sample.process_id.clone(),
            entry.map_or(SessionProcessState::Running, projection::state_of),
            entry
                .and_then(|entry| entry.seen.as_ref())
                .map(|seen| seen.line.clone())
                .unwrap_or_default(),
        )
    };
    let exhausted = watched
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .admission
        .get(&pid)
        .is_some_and(|entry| entry.exhaustion.is_some());
    let reason = notice.trim_end().to_string();
    waits::push(waits::WaitEvent {
        keys: keys_of(watched),
        process_id,
        change: if exhausted {
            waits::WaitChange::Exhaustion {
                step: waits::ExhaustionStep::Stopped,
                message: reason,
            }
        } else {
            waits::WaitChange::Stopped {
                reason,
                resource,
                command,
            }
        },
        state,
        owner: listed_owner(watched),
    });
}

/// Who the workload is listed under, if it is.
fn listed_owner(watched: &Arc<Mutex<Observation>>) -> Option<(String, SessionProcessOwner)> {
    watched
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .listed
        .as_ref()
        .map(|listing| (listing.session_id.clone(), listing.owner.clone()))
}

/// The keys the workload is registered under.
fn keys_of(watched: &Arc<Mutex<Observation>>) -> Vec<String> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, state)| {
            state
                .upgrade()
                .is_some_and(|state| Arc::ptr_eq(&state, watched))
        })
        .map(|(key, _)| key.clone())
        .collect()
}

fn configured_cap(value: Option<&str>) -> std::io::Result<Option<u64>> {
    value
        .map(|value| {
            value
                .parse::<u64>()
                .ok()
                .filter(|mib| *mib >= 16)
                .and_then(|mib| mib.checked_mul(MIB))
                .ok_or_else(|| {
                    std::io::Error::other(
                        "CHARIOX_PROCESS_MEMORY_LIMIT_MIB must be an integer of at least 16 MiB",
                    )
                })
        })
        .transpose()
}

/// Tells a stopped command's own error stream why, so the agent reading its
/// tool output sees the reason. Only a stream the command already writes to is
/// reopened, and only appended to.
fn announce(pid: u32, notice: &str) {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let writable = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/2")).is_ok_and(|info| {
            info.lines()
                .find_map(|line| line.strip_prefix("flags:"))
                .and_then(|flags| u32::from_str_radix(flags.trim(), 8).ok())
                .is_some_and(|flags| flags & libc::O_ACCMODE as u32 != libc::O_RDONLY as u32)
        });
        if !writable {
            return;
        }
        match std::fs::OpenOptions::new()
            .append(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(format!("/proc/{pid}/fd/2"))
        {
            Ok(mut file) => {
                let _ = file.write_all(notice.as_bytes());
            }
            // A socket cannot be reopened by path (provider tools such as
            // OpenCode give commands socket streams): send on its own copy.
            Err(_) => send_on_stream(pid, notice),
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (pid, notice);
}

/// Sends `notice` on the socket that is `pid`'s error stream, through a copy
/// of its descriptor. The copy shares the command's open file, so its flags
/// stay as they are: the send alone does not wait, and a full or closed
/// socket drops the line rather than holding the monitor.
#[cfg(target_os = "linux")]
fn send_on_stream(pid: u32, notice: &str) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: pidfd_open takes a pid and flags and returns a new descriptor or -1.
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if pidfd < 0 {
        return;
    }
    // SAFETY: pidfd_open returned this fresh descriptor.
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd as libc::c_int) };
    // SAFETY: pidfd_getfd takes a pidfd, a target descriptor number and flags.
    let stream = unsafe { libc::syscall(libc::SYS_pidfd_getfd, pidfd.as_raw_fd(), 2, 0) };
    if stream < 0 {
        return;
    }
    // SAFETY: pidfd_getfd returned this fresh close-on-exec descriptor.
    let stream = unsafe { OwnedFd::from_raw_fd(stream as libc::c_int) };
    // SAFETY: the buffer is the notice's bytes; MSG_NOSIGNAL keeps a closed
    // peer from raising SIGPIPE in the kernel.
    let _ = unsafe {
        libc::send(
            stream.as_raw_fd(),
            notice.as_ptr().cast(),
            notice.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
}

/// Why the workload's own process was stopped for memory.
struct MemoryStop {
    limit_bytes: u64,
    notice: String,
}

#[derive(Default)]
struct Observation {
    /// The accounting unit the workload belongs to (its agent, or itself).
    unit: String,
    cap: Option<u64>,
    in_cgroup: bool,
    /// The memory domain directory, which a hot reload hands to the next program.
    cgroup: Option<std::path::PathBuf>,
    /// OOM kills the owner's unit had counted when this workload began, so
    /// only kills since then are told as its own. Only Linux cgroups count them.
    #[cfg(target_os = "linux")]
    oom_baseline: u64,
    /// The workload's own process.
    root: u32,
    /// Whether each command may wait for room follows who submitted the line
    /// that started it: a person's own terminal command never does.
    submissions: submissions::Submissions,
    control: Option<mpsc::Sender<WatchCommand>>,
    outside_ended: bool,
    samples: Vec<ProcessSample>,
    commands: Vec<pool::CommandUse>,
    /// Per command of the harness, with all its jobs: since when none of its processes ran.
    still: std::collections::BTreeMap<u32, still::Seen>,
    disk_writes: std::collections::BTreeMap<u32, Vec<disk_use::VolumeWrites>>,
    /// Admission per command, by the command's top process.
    admission: std::collections::BTreeMap<u32, admission::Entry>,
    memory_stop: Option<MemoryStop>,
    /// Who Health lists the processes under when no run or terminal does.
    listed: Option<projection::Listing>,
    /// Set once the workload's own process ended: what it left running is
    /// still this owner's, listed, counted and stoppable until it ends.
    released: bool,
    /// The watched processes at the last sample, which a hot reload hands over.
    owned: Option<sampling::Owned>,
    /// Workloads memory exhaustion froze: when (Unix ms) and the command.
    frozen: std::collections::BTreeMap<u32, (u64, String)>,
    /// Workloads their owner started again by hand: never held again.
    exempt: std::collections::BTreeSet<u32>,
    /// Keys bound to this domain that currently have at least one open provider tool call.
    calls: tool_commands::Calls,
    /// Provider work has an explicit tool stream. Terminals and standalone
    /// process domains still group their own jobs at the shell boundary.
    provider: bool,
    matched: MatchedCommands,
    /// Runs whose open calls stayed with the kernel program that handed them over: until such a run
    /// tells of a call again, what its provider runs counts as its command.
    untold: std::collections::BTreeSet<String>,
}
impl Observation {
    fn set_calls(&mut self, key: &str, tools: Option<Vec<Arc<ToolCommand>>>) {
        self.calls.set(key, tools);
        self.matched.retain_open(&self.calls);
        self.untold.remove(key);
    }

    fn begin_provider_watch(&mut self) {
        if !self.provider {
            self.still.clear();
            self.provider = true;
        }
    }

    fn resident(&self) -> u64 {
        self.samples.iter().map(|p| p.resident_set_bytes).sum()
    }

    /// Whether `sample` still says what runs at `now_ms`. Past `FRESH_SAMPLE_MS` its
    /// process is looked up, so a command that ended leaves no later than that.
    fn counts(&self, sample: &ProcessSample, now_ms: u64) -> bool {
        let age = now_ms.saturating_sub(sample.sampled_at_ms);
        age <= FRESH_SAMPLE_MS
            || age <= KEPT_SAMPLE_MS
                && self
                    .owned
                    .as_ref()
                    .is_some_and(|owned| owned.runs(sample.pid))
    }

    /// The processes that run at `now_ms`, as last measured.
    fn current_samples(&self, now_ms: u64) -> impl Iterator<Item = &ProcessSample> {
        self.samples
            .iter()
            .filter(move |sample| self.counts(sample, now_ms))
    }
}

/// A run whose end its owner could not wait out, on its way to the runs
/// whose end is pending (`ProcessDomain::finish_end_later`,
/// `Run::finish_end_later`).
pub struct EndHandover {
    run: LeftRun,
    listing: Option<projection::Listing>,
    /// The run's watch, which takes the end one step further on its ticks.
    watch: Option<mpsc::Sender<WatchCommand>>,
    /// When the workload started, for its owner's end (`control::owner_ended`).
    started: u64,
}

impl EndHandover {
    /// Registers the run with its unreaped `leader` and the leader's owner:
    /// `reap` reaps the leader once it has exited and answers whether it is
    /// reaped (or can no longer be). The run stays registered until its end
    /// is over and its leader reaped, whatever is left of its watch or its
    /// owner: the kernel's maintenance pass takes it one step further on
    /// each pass (`step_pending_ends`), Stop ends it, and on macOS the stop
    /// deadline still finds its group.
    pub fn give(self, leader: u32, reap: Box<dyn FnMut() -> bool + Send>) {
        let pending = Arc::new(PendingEnd {
            leader,
            listing: self.listing,
            end: Mutex::new(Leftover {
                run: self.run,
                reap,
            }),
        });
        let owner_ended = {
            // As `ProcessDomain::release`: under the registry lock, so an
            // owner's end either finds the run registered or is found here.
            let _registry = registry().lock().unwrap_or_else(|e| e.into_inner());
            pending_ends().push(pending.clone());
            pending.listing.as_ref().is_some_and(|listing| {
                control::owner_ended(
                    self.started,
                    &listing.session_id,
                    &listing.owner,
                    listing.opened_by.as_deref(),
                )
            })
        };
        if owner_ended {
            // Its owner is gone already: its whole end, as the owner's
            // teardown asks it of every run it finds.
            pending.request_whole_end();
            pending.step();
        }
        if let Some(watch) = self.watch {
            // A watch already gone leaves it to the registry.
            let _ = watch.send(WatchCommand::FinishEnd(pending));
        }
    }
}

/// The runs whose end is pending (`EndHandover::give`).
static PENDING_ENDS: Mutex<Vec<Arc<PendingEnd>>> = Mutex::new(Vec::new());

fn pending_ends() -> std::sync::MutexGuard<'static, Vec<Arc<PendingEnd>>> {
    PENDING_ENDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A run whose end is pending, under the owner its workload was listed
/// under.
pub struct PendingEnd {
    leader: u32,
    listing: Option<projection::Listing>,
    end: Mutex<Leftover>,
}

impl PendingEnd {
    /// One step of the end, on a tick of the run's watch or a maintenance
    /// pass; whether it is over and the leader reaped.
    fn step(self: &Arc<Self>) -> bool {
        self.settle(Leftover::settled)
    }

    fn request_whole_end(&self) {
        // A run not opened yet has its whole end asked once it opens.
        if let Some(run) = self.end.lock().unwrap_or_else(|e| e.into_inner()).run() {
            run.request_end(EndKind::Whole);
        }
    }

    /// The run's whole end, waited for as `Run::end` waits, and the
    /// leader's reap once the record allows; whether both are done.
    fn end_now(self: &Arc<Self>) -> bool {
        self.settle(|left| {
            if let Some(run) = left.run() {
                run.end();
            }
            left.settled()
        })
    }

    fn settle(self: &Arc<Self>, step: impl FnOnce(&mut Leftover) -> bool) -> bool {
        let settled = step(&mut self.end.lock().unwrap_or_else(|e| e.into_inner()));
        if settled {
            pending_ends().retain(|pending| !Arc::ptr_eq(pending, self));
        }
        settled
    }
}

/// Stop: ends the pending runs whose listing `select` names (none: a run
/// whose owner is not known ends with a Stop of every owner). A run whose
/// end is still not over stays registered with its whole end asked, and
/// the maintenance pass takes it further (`step_pending_ends`).
fn end_pending_of(select: impl Fn(Option<&projection::Listing>) -> bool) {
    let chosen: Vec<_> = pending_ends()
        .iter()
        .filter(|pending| select(pending.listing.as_ref()))
        .cloned()
        .collect();
    for pending in chosen {
        pending.end_now();
    }
}

/// The kernel's maintenance pass (`pump_transport_runtime`): asks the one
/// pending-end worker for its next step (`step_pending_ends`) and never
/// waits. A Stop holds a pending run while it waits for its end, and on
/// macOS a step reads the host's process table: the pass goes on to its
/// other work meanwhile. A step already asked for covers this one.
pub fn nudge_pending_ends() {
    static WORKER: Mutex<Option<mpsc::SyncSender<()>>> = Mutex::new(None);
    let mut worker = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(nudge) = worker.as_ref() {
        match nudge.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => return,
            // Its worker panicked: a new one takes over.
            Err(mpsc::TrySendError::Disconnected(())) => {}
        }
    }
    let (nudge, nudged) = mpsc::sync_channel(1);
    let started = std::thread::Builder::new()
        .name("pending-ends".into())
        .spawn(move || {
            for () in nudged {
                step_pending_ends();
            }
        });
    match started {
        Ok(_) => {
            let _ = nudge.try_send(());
            *worker = Some(nudge);
        }
        Err(error) => crate::logging::warn_with_fields(
            "process_resources.pending_ends",
            "the pending-end worker did not start; the next maintenance pass starts it again",
            serde_json::json!({"error": error.to_string()}),
        ),
    }
}

/// Every pending run's end one bounded step further, whether or not its
/// watch or its owner is still there, until the end is over and the leader
/// reaped (`nudge_pending_ends`).
pub fn step_pending_ends() {
    let pending: Vec<_> = pending_ends().clone();
    for pending in pending {
        pending.step();
    }
}

/// A run whose end is still not over when a hot reload replaces the
/// program, as the next program takes it over: its leader, which the exec
/// keeps unreaped, its owner, and the run (Linux: its cgroup; macOS: its
/// group as verified while the leader was held).
#[cfg(unix)]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PendingHandover {
    leader: u32,
    listing: Option<projection::Listing>,
    #[cfg(target_os = "linux")]
    run: std::path::PathBuf,
    #[cfg(target_os = "macos")]
    run: Option<crate::runtime::containment::GroupHandover>,
}

#[cfg(unix)]
impl PendingHandover {
    pub fn leader(&self) -> u32 {
        self.leader
    }
}

/// Before a hot reload replaces the program: every pending run's whole end,
/// as Stop asks for it. The runs whose end is still not over are handed over
/// with their unreaped leaders, and the next program finishes them
/// (`adopt_pending`). They stay registered here for a replacement that
/// fails.
#[cfg(unix)]
pub fn hand_over_pending() -> Vec<PendingHandover> {
    let pending: Vec<_> = pending_ends().clone();
    pending
        .into_iter()
        .filter(|pending| !pending.end_now())
        .map(|pending| PendingHandover {
            leader: pending.leader,
            listing: pending.listing.clone(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            run: pending
                .end
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .run
                .hand_over(),
        })
        .collect()
}

/// The pending runs the previous program handed over (`hand_over_pending`),
/// registered again under their owners with their whole end asked: the
/// maintenance pass finishes each (`step_pending_ends`) and reaps its
/// leader, this program's child since the exec kept the PID, once the record
/// allows.
#[cfg(unix)]
pub fn adopt_pending(handed_over: Vec<PendingHandover>) {
    for pending in handed_over {
        let leader = pending.leader;
        let reap = move || {
            let mut status = 0;
            // SAFETY: a non-blocking wait on this process's own child; an
            // error means it can no longer be reaped.
            unsafe { libc::waitpid(leader as libc::pid_t, &mut status, libc::WNOHANG) != 0 }
        };
        #[cfg(target_os = "linux")]
        let run = match Run::handed_over(&pending.run) {
            Some(Ok(run)) => Some(LeftRun::Run(run)),
            // Its cgroup could not be opened (short of descriptors): it may
            // still hold the run's processes, so the run stays with its
            // leader and every step opens it again.
            Some(Err(_)) => Some(LeftRun::Unopened(pending.run)),
            None => None,
        };
        #[cfg(target_os = "macos")]
        let run = Run::handed_over(pending.run).map(LeftRun::Run);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let run: Option<LeftRun> = None;
        let Some(run) = run else {
            // No run of this kernel's: nothing of it is left to end.
            reap();
            continue;
        };
        match &run {
            LeftRun::Run(run) => run.request_end(EndKind::Whole),
            #[cfg(target_os = "linux")]
            LeftRun::Unopened(_) => {}
        }
        EndHandover {
            run,
            listing: pending.listing,
            watch: None,
            started: 0,
        }
        .give(leader, Box::new(reap));
    }
}

/// The exec of a hot reload, as a test makes it in a test process of its own
/// (`hot_reload::replace_program_for_test`): this program's pending runs are
/// gone with its memory, and none of their drops runs; their descriptors
/// close with that process.
#[cfg(any(test, feature = "test-support"))]
pub fn exec_for_test() {
    for pending in std::mem::take(&mut *pending_ends()) {
        let mut left = pending.end.lock().unwrap_or_else(|e| e.into_inner());
        // A watch still holding the entry finds an empty run, reaped.
        let gone = Leftover {
            run: LeftRun::Run(Run::new("exec-for-test").expect("a run")),
            reap: Box::new(|| true),
        };
        std::mem::forget(std::mem::replace(&mut *left, gone));
    }
}

/// A pending run's end, with its leader's owner.
struct Leftover {
    run: LeftRun,
    reap: Box<dyn FnMut() -> bool + Send>,
}

impl Leftover {
    /// The run, opened now if it could not be before (its whole end asked
    /// from then on); none while it still cannot be.
    fn run(&mut self) -> Option<&Run> {
        #[cfg(target_os = "linux")]
        if let LeftRun::Unopened(path) = &self.run {
            let run = Run::handed_over(path)?.ok()?;
            run.request_end(EndKind::Whole);
            self.run = LeftRun::Run(run);
        }
        match &self.run {
            LeftRun::Run(run) => Some(run),
            #[cfg(target_os = "linux")]
            LeftRun::Unopened(_) => None,
        }
    }

    /// One step of the end: whether it is over and the leader reaped, which
    /// the record allows only then.
    fn settled(&mut self) -> bool {
        let over = match self.run() {
            Some(run) => run.poll_end() == EndPoll::Ended && run.may_reap(),
            None => self.run.found_empty(),
        };
        over && (self.reap)()
    }
}

/// A pending run as its end finds it.
enum LeftRun {
    Run(Run),
    /// A run the previous program handed over (hot reload) whose cgroup this
    /// program could not open yet (short of descriptors): never taken for
    /// an empty one, it is over only once found empty or gone.
    #[cfg(target_os = "linux")]
    Unopened(std::path::PathBuf),
}

impl LeftRun {
    /// Whether a run not opened yet holds no process any more.
    fn found_empty(&self) -> bool {
        match self {
            Self::Run(_) => false,
            #[cfg(target_os = "linux")]
            Self::Unopened(path) => !cgroup::populated(path),
        }
    }

    /// What the next program needs to end the run (hot reload).
    #[cfg(target_os = "linux")]
    fn hand_over(&self) -> std::path::PathBuf {
        match self {
            Self::Run(run) => run.hand_over(),
            Self::Unopened(path) => path.clone(),
        }
    }

    #[cfg(target_os = "macos")]
    fn hand_over(&self) -> Option<crate::runtime::containment::GroupHandover> {
        let Self::Run(run) = self;
        run.hand_over()
    }
}

pub struct ProcessDomain {
    /// The workload's run; none only where the previous program (hot
    /// reload) started it outside this kernel's runs.
    run: Option<Run>,
    state: Arc<Mutex<Observation>>,
    stop: mpsc::Sender<WatchCommand>,
    worker: Option<JoinHandle<()>>,
    released: bool,
    started: u64,
}
impl ProcessDomain {
    pub fn is_released(&self) -> bool {
        self.released
    }

    /// Ends every process of the workload's run, whatever session or group
    /// it is in; whether none runs any more. A workload without a run has
    /// only its own process, which its owner ends.
    pub fn end_processes(&self) -> bool {
        self.run.as_ref().is_none_or(Run::end)
    }

    /// The workload's processes still alive besides `leader` (`Run::others_alive`).
    pub fn others_alive(&self, leader: u32) -> usize {
        self.run.as_ref().map_or(0, |run| run.others_alive(leader))
    }

    pub fn run(&self) -> Option<Run> {
        self.run.clone()
    }

    /// Whether the workload's leader may be reaped (`Run::may_reap`). A
    /// workload without a run has only its own process.
    pub fn may_reap(&self) -> bool {
        self.run.as_ref().is_none_or(Run::may_reap)
    }

    /// The run's end was not over when the workload's owner took its result.
    /// The run is registered from here with the unreaped leader its owner
    /// gives it (`EndHandover::give`), under the workload's listing. The
    /// watch takes the end one step on each of its ticks, reaps the leader
    /// once the record allows, and then ends with the run's last process,
    /// as a released workload does. None without a run: nothing is left to
    /// finish.
    pub fn finish_end_later(&mut self) -> Option<EndHandover> {
        let run = self.run.clone()?;
        let listing = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listed
            .clone();
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, state| !state.ptr_eq(&Arc::downgrade(&self.state)));
        // The watch thread owns itself from here (`Drop`).
        self.released = true;
        Some(EndHandover {
            run: LeftRun::Run(run),
            listing,
            watch: Some(self.stop.clone()),
            started: self.started,
        })
    }

    /// The workload's own process ended and its owner swept what it still
    /// owns; `opened_by` is the agent that opened a terminal owner. Processes that left on purpose (`setsid nohup job &`) are not
    /// ended with it: the memory watch stays until the last of them exits.
    /// An owner already gone for good gets nothing: they end with the domain.
    pub fn release(
        &mut self,
        session_id: &str,
        owner: SessionProcessOwner,
        opened_by: Option<String>,
    ) {
        let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        if control::owner_ended(self.started, session_id, &owner, opened_by.as_deref()) {
            return;
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.listed = Some(projection::Listing {
                session_id: session_id.to_string(),
                owner,
                opened_by,
            });
            state.released = true;
        }
        // A new workload of the same owner may bind the same key; the released
        // processes keep their own entry until the last of them ends.
        registry.retain(|_, state| !state.ptr_eq(&Arc::downgrade(&self.state)));
        registry.insert(
            format!("released-{:032x}", rand::random::<u128>()),
            Arc::downgrade(&self.state),
        );
        drop(registry);
        self.released = self.stop.send(WatchCommand::Release).is_ok();
    }
    /// Records a hold as the watch does once it has signalled the workload.
    #[cfg(test)]
    fn record_frozen_for_test(&self, pid: u32) {
        self.state
            .lock()
            .unwrap()
            .frozen
            .insert(pid, (1, "job".into()));
    }
    /// Queues a hold of the workload as memory exhaustion would.
    #[cfg(test)]
    fn freeze_for_test(&self, pid: u32) {
        let _ = self.stop.send(WatchCommand::ExhaustFreeze {
            pid,
            freeze: true,
            command: "job".into(),
            message: "held\n".into(),
        });
    }
    /// The memory domain a hot reload hands over with the process.
    pub fn cgroup_path(&self) -> Option<std::path::PathBuf> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cgroup.clone()
    }
    /// Who launched each command, which a hot reload hands over with the process.
    pub fn submissions(&self) -> Submissions {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.submissions.clone()
    }
    /// Set once the workload itself was the command stopped for memory.
    pub fn memory_limit_bytes(&self) -> Option<u64> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.memory_stop.as_ref().map(|stop| stop.limit_bytes)
    }
    /// What an owner without a typed outcome tells its reader about that stop.
    pub fn memory_stop_notice(&self) -> Option<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.memory_stop.as_ref().map(|stop| stop.notice.clone())
    }
    /// What the memory controller killed in this command's domain, whichever
    /// limit above it fired. A real OOM kill looks like `kill -9` otherwise.
    #[cfg(target_os = "linux")]
    pub fn oom_kill(&self) -> Option<OomKill> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        cgroup::oom_kill(state.cgroup.as_ref()?, state.oom_baseline)
    }
    #[cfg(not(target_os = "linux"))]
    pub fn oom_kill(&self) -> Option<OomKill> {
        None
    }
    /// The memory controller's kill of the domain's own process: it ended by
    /// `signal`, SIGKILL is the OOM killer's, and the controller counted a
    /// kill here since the domain started.
    pub fn oom_killed(&self, signal: Option<i32>) -> Option<OomKill> {
        (signal == Some(libc::SIGKILL))
            .then(|| self.oom_kill())
            .flatten()
    }
    /// Lists the processes in Health under `owner` (a process the agent
    /// started through a runtime tool rather than its provider run).
    pub fn list_as(&self, session_id: &str, owner: SessionProcessOwner) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).listed = Some(projection::Listing {
            session_id: session_id.to_string(),
            owner,
            opened_by: None,
        });
    }
    /// A provider may start its own helpers even before the first tool call
    /// or after handover. Never expose those as foreground commands.
    pub fn bind_provider_key(&self, key: &str) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.begin_provider_watch();
        }
        self.bind_key(key);
    }

    /// As [`Self::bind_provider_key`], for a run another kernel program handed over in the middle
    /// of its turn: its open calls are not known here.
    pub fn bind_adopted_provider_key(&self, key: &str) {
        self.bind_provider_key(key);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.calls.open.contains_key(key) {
            state.untold.insert(key.to_owned());
            // Any process may be one of the calls before.
            state.calls.first_command_at_ms = Some(0);
        }
    }

    pub fn bind_key(&self, key: &str) {
        let wake = {
            let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
            let open_tool_keys = open_tool_keys().lock().unwrap_or_else(|e| e.into_inner());
            registry.retain(|_, state| state.strong_count() > 0);
            let previous = registry
                .insert(key.to_string(), Arc::downgrade(&self.state))
                .and_then(|old| old.upgrade())
                .filter(|old| !Arc::ptr_eq(old, &self.state));
            let tools = open_tool_keys.get(key).cloned();
            drop(registry);
            if let Some(old) = previous {
                old.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_calls(key, None);
            }
            if let Some(tools) = tools {
                let mut observation = self.state.lock().unwrap_or_else(|e| e.into_inner());
                observation.begin_provider_watch();
                observation.set_calls(key, Some(tools));
                observation.control.clone()
            } else {
                None
            }
        };
        if let Some(control) = wake {
            let _ = control.send(WatchCommand::Wake);
        }
    }
    pub fn unbind_key(&self, key: &str) {
        let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        let _open_tool_keys = open_tool_keys().lock().unwrap_or_else(|e| e.into_inner());
        if registry
            .get(key)
            .is_some_and(|state| state.ptr_eq(&Arc::downgrade(&self.state)))
        {
            registry.remove(key);
        }
        drop(registry);
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_calls(key, None);
    }
}
impl Drop for ProcessDomain {
    fn drop(&mut self) {
        control::domain_dropped(self.started);
        if self.released {
            // The watch thread owns the domain from here and ends with its last process.
            self.worker.take();
        } else {
            let _ = self.stop.send(WatchCommand::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if self.released {
            return;
        }
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, state| !state.ptr_eq(&Arc::downgrade(&self.state)));
    }
}

fn registry(
) -> &'static Mutex<std::collections::BTreeMap<String, std::sync::Weak<Mutex<Observation>>>> {
    static REGISTRY: std::sync::OnceLock<
        Mutex<std::collections::BTreeMap<String, std::sync::Weak<Mutex<Observation>>>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

/// Keys with at least one open provider tool call, kept across domain spawns or
/// replacements so `bind_key` preserves the capped backoff window.
/// Lock order: always acquire `registry()` before `open_tool_keys()`, then `Observation`.
fn open_tool_keys() -> &'static Mutex<OpenTools> {
    static OPEN_TOOL_KEYS: std::sync::OnceLock<Mutex<OpenTools>> = std::sync::OnceLock::new();
    OPEN_TOOL_KEYS.get_or_init(Mutex::default)
}

/// Records whether `key` currently has any open provider tool call. While open,
/// backoff is capped at `OPEN_TOOL_MAX_INTERVAL` (1 s) instead of 15 s so a
/// heavy child that starts late inside the tool is noticed well within the 5 s
/// runaway horizon; when `wake` is `true` (e.g. a newly opened tool), any
/// backed-off watch also wakes immediately.
pub fn set_open_tools_for_key(key: &str, tools: Option<Vec<Arc<ToolCommand>>>, wake: bool) {
    let control = {
        let registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut open_tool_keys = open_tool_keys().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tools) = &tools {
            open_tool_keys.insert(key.to_owned(), tools.clone());
        } else {
            open_tool_keys.remove(key);
        }
        let state = registry.get(key).and_then(std::sync::Weak::upgrade);
        drop(registry);
        state.and_then(|state| {
            let mut observation = state.lock().unwrap_or_else(|e| e.into_inner());
            observation.begin_provider_watch();
            observation.set_calls(key, tools);
            wake.then(|| observation.control.clone()).flatten()
        })
    };
    if let Some(control) = control {
        let _ = control.send(WatchCommand::Wake);
    }
}

/// Wakes a backed-off watch bound to `key` so the next sample runs at full
/// cadence without pinning an idle workload at 4 Hz if no process work follows.
pub fn wake_for_key(key: &str) {
    let Some(state) = observation_for_key(key) else {
        return;
    };
    let control = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.begin_provider_watch();
        state.control.clone()
    };
    if let Some(control) = control {
        let _ = control.send(WatchCommand::Wake);
    }
}
/// The process table reads of the watch of `root` fail with `errno`, or
/// work again (none). A failure that is no shortage stops the watch, as a
/// table it cannot use does.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub fn table_fails_for_test(root: u32, errno: Option<i32>) {
    sampling::table_failure::set(root, errno);
}

/// A pending run's end that another thread holds for `hold`, as a Stop
/// holds one while it waits for its run; returns once it is held, with that
/// thread and whether the run is still pending. Its run is empty, so it ends
/// on the first step that gets it.
#[cfg(any(test, feature = "test-support"))]
pub fn pending_end_held_for_test(hold: Duration) -> (JoinHandle<()>, impl Fn() -> bool) {
    let pending = Arc::new(PendingEnd {
        // No process: the reap below stands for one.
        leader: 0,
        listing: None,
        end: Mutex::new(Leftover {
            run: LeftRun::Run(Run::new("pending-end-held-for-test").expect("a run")),
            reap: Box::new(|| true),
        }),
    });
    pending_ends().push(pending.clone());
    let (held, holding) = mpsc::channel();
    let holder = {
        let pending = pending.clone();
        std::thread::spawn(move || {
            let _end = pending.end.lock().unwrap_or_else(|e| e.into_inner());
            let _ = held.send(());
            std::thread::sleep(hold);
        })
    };
    holding.recv().expect("the end is held");
    let registered = move || {
        pending_ends()
            .iter()
            .any(|registered| Arc::ptr_eq(registered, &pending))
    };
    (holder, registered)
}

/// Runs `f` while this thread holds the registry lock, as worker cleanup does.
#[cfg(any(test, feature = "test-support"))]
pub fn with_registry_held<R>(f: impl FnOnce() -> R) -> R {
    let _held = registry().lock().unwrap_or_else(|e| e.into_inner());
    f()
}

pub fn samples_for_key(key: &str) -> Vec<ProcessSample> {
    let state = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade);
    state
        .map(|state| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_samples(crate::session::unix_epoch_ms())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

const COMMAND_START_SLACK_MS: u64 = 2_000;

fn running_command_in_observation(
    foreground: Option<&str>,
    observation: &Observation,
    turn_started_at_ms: Option<u64>,
    now_ms: u64,
) -> Option<(String, u64)> {
    observation
        .samples
        .iter()
        .filter_map(|sample| {
            let effective = if let Some(key) =
                foreground.filter(|key| observation.provider && !observation.untold.contains(*key))
            {
                let command = observation.matched.roots.get(&sample.pid)?;
                if !command.owns(key, &sample.process_id) {
                    return None;
                }
                command.effective
            } else {
                observation
                    .commands
                    .iter()
                    .find(|c| !c.root && c.pid == sample.pid)?
                    .effective
            };
            if sample.outlived || !observation.counts(sample, now_ms) {
                return None;
            }
            let started_at_ms = sample.sampled_at_ms.saturating_sub(sample.age_ms);
            if turn_started_at_ms.is_some_and(|turn_start| {
                started_at_ms < turn_start.saturating_sub(COMMAND_START_SLACK_MS)
            }) {
                return None;
            }
            let effective = observation
                .samples
                .iter()
                .find(|candidate| candidate.pid == effective)
                .unwrap_or(sample);
            let name = effective.command.trim();
            let label = if name.is_empty() {
                sample.command.trim()
            } else {
                name
            };
            let label = if label.is_empty() {
                "a command".to_owned()
            } else {
                label.to_owned()
            };
            Some((label, started_at_ms))
        })
        .min_by_key(|(_, started_at_ms)| *started_at_ms)
}

/// Oldest live non-harness child command currently running inside `key`'s process domain.
/// When `turn_started_at_ms` is given, ignores commands that started before the current turn
/// (such as provider startup helpers or detached daemons from earlier turns) so they cannot
/// mask a real stall.
pub fn running_command_for_key(
    key: &str,
    turn_started_at_ms: Option<u64>,
    now_ms: u64,
) -> Option<(String, u64)> {
    let state = observation_for_key(key)?;
    let observation = state.lock().unwrap_or_else(|e| e.into_inner());
    running_command_in_observation(Some(key), &observation, turn_started_at_ms, now_ms)
}

/// Resume must not interrupt a child left running after its tool returned.
/// Keep the whole-domain check separate from the turn's foreground wait.
pub fn has_running_child_for_key(key: &str, turn_started_at_ms: Option<u64>, now_ms: u64) -> bool {
    let Some(state) = observation_for_key(key) else {
        return false;
    };
    let observation = state.lock().unwrap_or_else(|e| e.into_inner());
    running_command_in_observation(None, &observation, turn_started_at_ms, now_ms).is_some()
}

/// Non-blocking variant of `running_command_for_key` for wake-scheduler tree publication:
/// returns `None` when the process registry or observation mutex is contended so callers can
/// skip the tick instead of blocking; `Some(command)` when read without contention.
pub fn try_running_command_for_key(
    key: &str,
    turn_started_at_ms: Option<u64>,
    now_ms: u64,
) -> Option<Option<(String, u64)>> {
    let state = {
        let guard = registry().try_lock().ok()?;
        guard.get(key).and_then(std::sync::Weak::upgrade)
    };
    let Some(state) = state else {
        return Some(None);
    };
    let observation = state.try_lock().ok()?;
    Some(running_command_in_observation(
        Some(key),
        &observation,
        turn_started_at_ms,
        now_ms,
    ))
}

fn observation_for_key(key: &str) -> Option<Arc<Mutex<Observation>>> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade)
}

fn with_submissions_for_key(key: &str, update: impl FnOnce(&mut submissions::Submissions)) {
    if let Some(state) = observation_for_key(key) {
        update(&mut state.lock().unwrap_or_else(|e| e.into_inner()).submissions);
    }
}

/// The workload of `key` is a terminal's shell: its own start is a person's,
/// and `reports_lines` says whether the shell marks the lines it runs.
pub fn bind_terminal_for_key(key: &str, reports_lines: bool) {
    with_submissions_for_key(key, |lines| lines.for_terminal(reports_lines));
}

/// An Enter was accepted at the prompt of the terminal bound to `key`: the
/// command its line starts may wait for room unless a person submitted it.
pub fn submit_line_for_key(key: &str, holdable: bool) {
    let Some(state) = observation_for_key(key) else {
        return;
    };
    let root = {
        let observation = state.lock().unwrap_or_else(|e| e.into_inner());
        observation
            .submissions
            .takes_over(holdable)
            .then_some(observation.root)
    };
    // Read outside the lock: the sampler waits for it.
    let alive = root.map(sampling::live_groups).unwrap_or_default();
    let control = {
        let mut observation = state.lock().unwrap_or_else(|e| e.into_inner());
        observation
            .submissions
            .submit(holdable, std::time::Instant::now(), &alive);
        observation.control.clone()
    };
    if let Some(control) = control {
        let _ = control.send(WatchCommand::Wake);
    }
}

/// The shell of the terminal bound to `key` started the next accepted line.
pub fn line_started_for_key(key: &str) {
    let Some(state) = observation_for_key(key) else {
        return;
    };
    let control = {
        let mut observation = state.lock().unwrap_or_else(|e| e.into_inner());
        observation
            .submissions
            .line_started(std::time::Instant::now());
        observation.control.clone()
    };
    if let Some(control) = control {
        let _ = control.send(WatchCommand::Wake);
    }
}

/// The shell is back at its prompt; `jobs` are the process groups of its job
/// table.
pub fn line_finished_for_key(key: &str, jobs: &[u32]) {
    with_submissions_for_key(key, |lines| {
        lines.line_finished(jobs, std::time::Instant::now())
    });
}

fn process_group(pid: u32) -> Option<u32> {
    // SAFETY: getpgid only reads the kernel's process table.
    let group = unsafe { libc::getpgid(i32::try_from(pid).ok()?) };
    u32::try_from(group).ok().filter(|group| *group > 1)
}

/// Whether the command whose top process is `pid` may wait, once the sampler
/// has seen it.
#[cfg(any(test, feature = "test-support"))]
pub fn command_holdable_for_key(key: &str, pid: u32) -> Option<bool> {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .and_then(std::sync::Weak::upgrade)
        .and_then(|state| {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .admission
                .get(&pid)
                .map(|entry| entry.holdable())
        })
}

pub fn has_key(key: &str) -> bool {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .is_some_and(|state| state.strong_count() > 0)
}

#[cfg(any(test, feature = "test-support"))]
pub fn snapshot_row_count_for_test() -> usize {
    sampling::process_rows(std::process::id())
        .map(|rows| rows.len())
        .unwrap_or(0)
}
