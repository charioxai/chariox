// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The shared ceiling (PC-06, PC-07): nobody is stopped while the pool has
//! room; under pressure exactly one command yields, never its owner's root.
use super::*;

/// On Linux a fixture dies with its parent, stopped or not: a test that is
/// killed must not leave commands behind, and a stopped orphan never exits.
/// Other platforms rely on the workload's tree cleanup.
pub const DIE_WITH_PARENT: &str =
    r#"import ctypes,sys;sys.platform == "linux" and ctypes.CDLL(None).prctl(1,9);"#;

/// A disk writer (4 MiB every half second): it writes at most 256 MiB in its
/// life and ends with its parent or its scratch directory.
pub fn writer_command() -> String {
    format!(
        "python3 -c '{DIE_WITH_PARENT}import os,sys,time\nf=open(sys.argv[1],\"wb\")\nfor _ in range(64):\n if not os.path.isdir(os.path.dirname(sys.argv[1])): break\n f.write(os.urandom(4194304)); f.flush(); os.fsync(f.fileno()); time.sleep(0.5)' \"$0/out\""
    )
}

pub const ALLOC: &str = "import ctypes,sys,time
if sys.platform == \"linux\": ctypes.CDLL(None).prctl(1,9)
start,rate,top=map(int,sys.argv[1:4])
b=[bytearray(start*1048576)] if start else []
total=start
step=8/rate if rate else 0
next_at=time.monotonic()
while rate and total<top:
    b.append(bytearray(8*1048576)); total+=8
    next_at+=step
    delay=next_at-time.monotonic()
    if delay>0: time.sleep(delay)
    elif delay<-step: next_at=time.monotonic()
time.sleep(60)
";

/// Under CPU contention, faulting an 8 MiB chunk takes non-zero time; pacing
/// against `time.monotonic()` keeps the effective growth rate near `rate`
/// instead of drifting below `RATE * 3 / 4`, while resetting after a long
/// pause (`SIGSTOP`/`SIGCONT`) avoids a catch-up allocation burst.
#[test]
fn alloc_paces_against_allocation_overhead_and_does_not_burst_after_a_stall() {
    let check = r#"import ctypes,sys,time,types
source=sys.argv[1]
now=[0.0]
def fake_monotonic():
    return now[0]
sleeps=[]
def fake_sleep(dt):
    if dt == 60:
        return
    sleeps.append(dt)
    now[0]+=dt
alloc_times=[]
step_num=[0]
class FakeBytearray(bytes):
    def __new__(cls, n):
        if n == 8*1048576:
            step_num[0]+=1
            # Simulate 18 ms allocation/page-fault overhead per 8 MiB step,
            # plus a 200 ms pause (as from SIGSTOP/SIGCONT) on step 10.
            now[0]+=0.018
            if step_num[0] == 10:
                now[0]+=0.200
            alloc_times.append(now[0])
        return b""
fake_time=types.SimpleNamespace(sleep=fake_sleep, monotonic=fake_monotonic)
sys.argv=["alloc.py","100","200","300"]
scope={"bytearray":FakeBytearray,"__fake_time":fake_time}
exec(source.replace("import ctypes,sys,time","import ctypes,sys; time=__fake_time"),scope)
# Steps 1..9 (before the simulated pause): effective rate must stay near 200 MiB/s.
steady_elapsed=alloc_times[8]-alloc_times[0]
steady_rate=(8*8)/steady_elapsed
assert 150.0 <= steady_rate <= 250.0, f"steady_rate={steady_rate}"
# Steps 11..25 (after the 200 ms pause): must resume paced, not burst immediately.
post_pause_gaps=[alloc_times[i]-alloc_times[i-1] for i in range(11,len(alloc_times))]
assert min(post_pause_gaps) >= 0.035, f"post-pause burst detected: min gap {min(post_pause_gaps)}"
"#;
    let output = std::process::Command::new("python3")
        .args(["-c", check, ALLOC])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Exercise both workloads with the platform and libc surface macOS provides.
#[test]
fn allocation_and_parent_death_fixtures_run_without_linux_prctl() {
    let check = r#"import ctypes,sys,time
source,prefix,platform=sys.argv[1:]
sys.platform=platform
calls=[]
class Libc:
    def prctl(self,*args): calls.append(args)
ctypes.CDLL=lambda _: Libc() if platform == "linux" else object()
time.sleep=lambda _: None
sys.argv=["alloc.py","1","8","9"]
scope={}
exec(source,scope)
assert scope["total"] == 9
assert sum(map(len,scope["b"])) == 9*1048576
exec(prefix+"hook_finished=True",scope)
assert scope["hook_finished"]
assert calls == ([(1,9),(1,9)] if platform == "linux" else [])
"#;
    for platform in ["darwin", "linux"] {
        let output = std::process::Command::new("python3")
            .args(["-c", check, ALLOC, DIE_WITH_PARENT, platform])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{platform}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

pub struct Workload {
    child: std::process::Child,
    pub domain: ProcessDomain,
    pub dir: std::path::PathBuf,
}
impl Workload {
    /// A shell root running named commands; each is `name start_mib rate_mib_s top_mib`.
    pub fn start(prepared: PreparedDomain, commands: &[(&str, u64, u64, u64)]) -> Self {
        let commands = commands
            .iter()
            .map(|(name, start, rate, top)| {
                (
                    *name,
                    format!("python3 \"$0/alloc.py\" {start} {rate} {top}"),
                )
            })
            .collect::<Vec<_>>();
        Self::run(prepared, &commands)
    }
    /// A shell root running named shell commands in the background; `$0` is
    /// the workload's directory, holding `alloc.py`.
    pub fn run(prepared: PreparedDomain, commands: &[(&str, String)]) -> Self {
        Self::run_under(prepared, false, false, commands)
    }
    /// The same under a launcher, as a provider's wrapper runs its server:
    /// a non-shell root whose shell starts the commands.
    pub fn launched(prepared: PreparedDomain, commands: &[(&str, String)]) -> Self {
        Self::run_under(prepared, true, false, commands)
    }
    /// The commands wait for `go()`: the test sets the domain's policy first,
    /// as a terminal does before its shell runs a line.
    pub fn gated(prepared: PreparedDomain, commands: &[(&str, String)]) -> Self {
        Self::run_under(prepared, false, true, commands)
    }
    /// Another program's watch of the same workload: a hot reload starts one
    /// while the first program's ends with its `exec`.
    pub fn watched_again(&self, prepared: PreparedDomain) -> ProcessDomain {
        prepared.start(self.child.id()).unwrap()
    }
    pub fn go(&self, commands: &[&str]) {
        std::fs::write(self.dir.join("go"), "").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while commands
            .iter()
            .any(|name| !self.dir.join(format!("{name}.pid")).exists())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "commands did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn run_under(
        prepared: PreparedDomain,
        launcher: bool,
        gated: bool,
        commands: &[(&str, String)],
    ) -> Self {
        let dir = std::env::temp_dir().join(format!("pc-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("alloc.py"), ALLOC).unwrap();
        let mut script = String::new();
        if gated {
            script.push_str("while [ ! -e \"$0/go\" ]; do sleep 0.05; done; ");
        }
        for (name, command) in commands {
            script.push_str(&format!(
                "{command} 2>\"$0/{name}.err\" & echo $! > \"$0/{name}.pid.tmp\" && mv \"$0/{name}.pid.tmp\" \"$0/{name}.pid\"; "
            ));
        }
        script.push_str("wait");
        let mut argv = vec!["-c".into(), script, dir.to_string_lossy().into_owned()];
        if launcher {
            // A launcher whose server starts the shell running the commands.
            let server = "import subprocess,sys; sys.exit(subprocess.call(sys.argv[1:]))";
            argv.splice(
                0..0,
                [
                    "-c".to_string(),
                    format!("import subprocess,sys; sys.exit(subprocess.call([sys.executable, '-c', '{server}'] + sys.argv[1:]))"),
                    "/bin/sh".into(),
                ],
            );
        }
        let (program, args) =
            prepared.command(if launcher { "python3" } else { "/bin/sh" }.into(), argv);
        let mut command = prepared.joined(std::process::Command::new(program));
        command.args(args);
        // SAFETY: only `prctl` runs between fork and exec. The root dies with
        // the test that started it; its commands die with it.
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        let domain = prepared.start(child.id()).unwrap();
        if gated {
            return Self { child, domain, dir };
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while commands
            .iter()
            .any(|(name, ..)| !dir.join(format!("{name}.pid")).exists())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "commands did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { child, domain, dir }
    }
    pub fn pid(&self, name: &str) -> i32 {
        std::fs::read_to_string(self.dir.join(format!("{name}.pid")))
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
    }
    pub fn alive(&mut self, name: &str) -> bool {
        let pid = self.pid(name);
        // The test's own children: reap one that ended so it reads as gone.
        let mut status = 0;
        unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        crate::test_support::process_alive(pid)
    }
    /// Admission stopped the command (`SIGSTOP`): it waits.
    #[cfg(target_os = "linux")]
    pub fn waiting(&self, name: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{}/stat", self.pid(name)))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_string))
            })
            .is_some_and(|state| state == "T")
    }
    pub fn root_alive(&mut self) -> bool {
        self.exit_status().is_none()
    }
    pub fn exit_status(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().unwrap()
    }
    /// What the command was told on its own error stream.
    #[cfg(target_os = "linux")]
    pub fn told(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(format!("{name}.err"))).unwrap_or_default()
    }
    /// The stopped command was told why on its own error stream. Only Linux
    /// can reopen another process's stream; elsewhere the stop is silent.
    pub fn assert_told(&self, name: &str, reason: &str) {
        #[cfg(target_os = "linux")]
        {
            let notice = self.told(name);
            assert!(
                notice.contains(reason),
                "{name} was not told why: {notice:?}"
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (name, reason);
    }
}
impl Drop for Workload {
    // The domain, dropped after this, ends what the root left running, but it
    // may not have sampled a command yet, and one admission stopped outlives
    // the root: it reparents to PID 1 and, for a writer, fills the disk. So
    // the whole tree goes with the root, `SIGKILL` being the only signal a
    // stopped process obeys.
    fn drop(&mut self) {
        let tree = super::session_sweep::descendants(self.child.id() as i32);
        let _ = self.child.kill();
        let _ = self.child.wait();
        for pid in &tree {
            // SAFETY: a positive PID read from the process table a moment ago.
            unsafe { libc::kill(*pid, libc::SIGKILL) };
        }
        // Nothing may outlive the scratch directory its command line names.
        for pid in processes_naming(&self.dir) {
            // SAFETY: a positive PID of a process whose command line names this workload's directory.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut stray = processes_naming(&self.dir);
        while !stray.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            stray = processes_naming(&self.dir);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        if !std::thread::panicking() {
            assert!(
                stray.is_empty(),
                "commands outlived the workload: {stray:?}"
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while tree
                .iter()
                .any(|pid| crate::test_support::process_alive(*pid))
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "a workload's commands outlived it: {tree:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// The processes whose command line names `dir` (the workload's scratch directory).
#[cfg(target_os = "linux")]
fn processes_naming(dir: &std::path::Path) -> Vec<i32> {
    let name = dir.to_string_lossy().into_owned();
    let me = std::process::id() as i32;
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| *pid != me)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(&name))
        })
        .collect()
}
#[cfg(not(target_os = "linux"))]
fn processes_naming(_dir: &std::path::Path) -> Vec<i32> {
    Vec::new()
}

/// Commands admission stopped, under a root that waits on them: what a
/// disk-limit cell leaves behind when its workload is dropped.
#[cfg(unix)]
#[test]
fn dropping_a_workload_ends_the_commands_admission_stopped() {
    let pool = pool(768);
    let workload = Workload::run(
        domain(&pool, "stopped", false),
        &[("job", "sh -c 'sleep 60 & wait'".into())],
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut tree = super::session_sweep::descendants(workload.child.id() as i32);
    while tree.len() < 2 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        tree = super::session_sweep::descendants(workload.child.id() as i32);
    }
    assert!(tree.len() >= 2, "the command did not start: {tree:?}");
    for pid in &tree {
        // SAFETY: a positive PID of this test's own process tree.
        unsafe { libc::kill(*pid, libc::SIGSTOP) };
    }
    drop(workload);
    std::thread::sleep(Duration::from_millis(500));
    let left = tree
        .iter()
        .filter(|pid| crate::test_support::process_alive(**pid))
        .collect::<Vec<_>>();
    assert!(
        left.is_empty(),
        "stopped commands outlived the workload: {left:?}"
    );
}

pub fn pool(ceiling_mib: u64) -> Arc<pool::Pool> {
    Arc::new(pool::Pool::new(ceiling_mib * MIB, false))
}

pub fn domain(pool: &Arc<pool::Pool>, unit: &str, cgroup: bool) -> PreparedDomain {
    if cgroup {
        let prepared = PreparedDomain::in_pool(unit, None, pool.clone()).unwrap();
        #[cfg(target_os = "linux")]
        assert!(prepared.cgroup().is_some(), "cgroup delegation required");
        prepared
    } else {
        PreparedDomain::watchdog(unit, None, pool.clone())
    }
}

pub fn settle(seconds: u64) {
    std::thread::sleep(Duration::from_secs(seconds));
}

/// Waits for what the watch does by itself. How soon depends on how much processor time the
/// commands and the watch get, so a busy machine only makes it later.
pub fn until(what: &str, seen: impl FnMut() -> bool) {
    until_or(seen, || what.to_string());
}

/// Like [`until`], but formats the timeout reason at the deadline (for example,
/// reporting the pool's memory in use when a pause never happened).
pub fn until_or(mut seen: impl FnMut() -> bool, mut reason: impl FnMut() -> String) {
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    while !seen() {
        if std::time::Instant::now() >= deadline {
            panic!("{}", reason());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Formats the pool's memory usage and ceiling when a pause wait hits its upper end.
#[cfg(target_os = "linux")]
pub fn pool_memory_summary(pool: &pool::Pool) -> String {
    let members = pool.members();
    let room = pool.room(&members).memory;
    let in_use = pool.ceiling.saturating_sub(room);
    format!(
        "{} MiB in use of {} MiB ceiling ({} MiB room left)",
        in_use / MIB,
        pool.ceiling / MIB,
        room / MIB
    )
}

#[cfg(target_os = "linux")]
fn until_paused_on_full_pool(what: &str, pool: &pool::Pool, workload: &Workload, name: &str) {
    // Require a continuous 3-second paused window on the full pool so:
    // (1) a product that pauses the grower and then stops the holder still fails alive checks, and
    // (2) a transient pause followed by a brief resume on a busy machine does not return early.
    let mut paused_since: Option<std::time::Instant> = None;
    until_or(
        || {
            let paused = workload.waiting(name)
                && pool.room(&pool.members()).memory < admission::growth_room(pool.ceiling);
            if paused {
                let since = *paused_since.get_or_insert_with(std::time::Instant::now);
                since.elapsed() >= Duration::from_secs(3)
            } else {
                paused_since = None;
                false
            }
        },
        || format!("{what} ({})", pool_memory_summary(pool)),
    );
}

/// Waits for a paused command to continue and stay unpaused across a short settle window
/// so callers' subsequent `alive` checks catch a command that was being ended instead.
pub fn until_continued(what: &str, mut still_waiting: impl FnMut() -> bool) {
    until(what, || !still_waiting());
    settle(1);
    assert!(!still_waiting(), "{what}");
}

fn lone_owner(cgroup: bool) {
    let pool = pool(768);
    // 640 of 768 MiB: most of the ceiling, and far above any per-agent default.
    let mut lone = Workload::start(domain(&pool, "lone", cgroup), &[("big", 640, 0, 0)]);
    settle(3);
    assert!(
        lone.alive("big"),
        "a lone owner was stopped while the pool had room"
    );
    assert!(lone.root_alive());
    assert_eq!(lone.domain.memory_limit_bytes(), None);
}

#[cfg(unix)]
#[test]
fn a_lone_owner_uses_most_of_the_ceiling_untouched() {
    lone_owner(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn a_lone_owner_uses_most_of_the_ceiling_untouched_in_its_cgroup() {
    lone_owner(true);
}

fn six_owners(cgroup: bool) {
    let pool = pool(768);
    let mut first = Workload::start(domain(&pool, "first", cgroup), &[("big", 300, 0, 0)]);
    settle(1);
    // Five more owners: the share falls to 128 MiB, far below the first's 300.
    let mut others = (0..5)
        .map(|n| {
            Workload::start(
                domain(&pool, &format!("other-{n}"), cgroup),
                &[("small", 20, 0, 0)],
            )
        })
        .collect::<Vec<_>>();
    settle(3);
    assert!(
        first.alive("big"),
        "launching agents interrupted a running one"
    );
    assert!(others.iter_mut().all(|other| other.alive("small")));
}

#[cfg(unix)]
#[test]
fn starting_owners_never_interrupts_one_above_its_new_share() {
    six_owners(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn starting_owners_never_interrupts_one_above_its_new_share_in_cgroups() {
    six_owners(true);
}

/// A sits furthest above its share; B grows from `start` MiB at `rate` MiB/s
/// to 1000 MiB; C is small. B passes the pressure line near 540 MiB, while A
/// (800 MiB) is still the larger; with A's big command gone the pool has room.
fn pressure(
    cgroup: bool,
    start: u64,
    rate: u64,
    seconds: u64,
) -> (Workload, Workload, Workload, Arc<pool::Pool>) {
    pressure_in(pool(1536), cgroup, start, rate, seconds)
}

fn pressure_in(
    pool: Arc<pool::Pool>,
    cgroup: bool,
    start: u64,
    rate: u64,
    seconds: u64,
) -> (Workload, Workload, Workload, Arc<pool::Pool>) {
    let a = Workload::start(
        domain(&pool, "a", cgroup),
        &[("big", 800, 0, 0), ("idle", 0, 0, 0)],
    );
    let c = Workload::start(domain(&pool, "c", cgroup), &[("small", 20, 0, 0)]);
    // The holder's startup allocation must not contribute pressure attributed to the grower.
    let big_pid = u32::try_from(a.pid("big")).expect("the holder PID should be positive");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let ready = a
            .domain
            .state
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|command| {
                command.pid == big_pid
                    && command.resident >= 800 * MIB
                    && command.measured_growth == 0
            });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the holder never finished its startup allocation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let b = Workload::start(
        domain(&pool, "b", cgroup),
        &[("idle", 0, 0, 0), ("grow", start, rate, 1000)],
    );
    settle(seconds);
    (a, b, c, pool)
}

fn slow_growth_is_paused_before_anything_is_stopped(cgroup: bool) {
    #[cfg(target_os = "linux")]
    let (mut a, mut b, mut c, pool) = pressure(cgroup, 300, 48, 0);
    #[cfg(not(target_os = "linux"))]
    let (mut a, mut b, mut c, _pool) = pressure(cgroup, 300, 48, 9);
    #[cfg(target_os = "linux")]
    until_paused_on_full_pool(
        "the newest growing command was not paused",
        &pool,
        &b,
        "grow",
    );
    assert!(
        a.alive("big") && a.alive("idle") && a.root_alive(),
        "a command was stopped where the growing one could wait"
    );
    assert!(b.root_alive() && b.alive("grow") && b.alive("idle"));
    #[cfg(target_os = "linux")]
    assert!(
        b.waiting("grow"),
        "the newest growing command was not paused"
    );
    assert!(c.alive("small"));
    assert_eq!(a.domain.memory_limit_bytes(), None);
    // Room frees: the paused command continues by itself.
    unsafe { libc::kill(a.pid("big"), libc::SIGKILL) };
    #[cfg(target_os = "linux")]
    until_continued("the paused command did not continue", || b.waiting("grow"));
    #[cfg(not(target_os = "linux"))]
    settle(3);
    assert!(b.alive("grow"));
}

#[cfg(unix)]
#[test]
fn pressure_pauses_the_newest_growing_command_before_stopping_any() {
    slow_growth_is_paused_before_anything_is_stopped(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn pressure_pauses_the_newest_growing_command_before_stopping_any_in_cgroups() {
    slow_growth_is_paused_before_anything_is_stopped(true);
}

/// The program of an agent's tool call starts a grower and ends: the grower is
/// then a command of its own, seen for the first time. It must read as the
/// grower it is, or a pass that finds the pool full cannot pause it and ends
/// the idle command beside it instead.
#[cfg(target_os = "linux")]
#[test]
fn a_command_a_shell_leaves_behind_keeps_the_growth_it_had_inside_it() {
    let pool = pool(4096);
    let wrapper = "sh -c 'sed 2d \"$1/alloc.py\" > \"$1/grow.py\"; python3 \"$1/grow.py\" 300 100 3000 & echo $! > \"$1/grow.pid.tmp\" && mv \"$1/grow.pid.tmp\" \"$1/grow.pid\"; exec sleep 2' sh \"$0\"";
    let workload = Workload::run(
        domain(&pool, "agent", false),
        &[("wrapper", wrapper.into())],
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !workload.dir.join("grow.pid").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the grower did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let grower = std::fs::read_to_string(workload.dir.join("grow.pid"))
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    // Its parent ends two seconds after starting it: the first time the grower
    // is a command of its own, it has been growing all along.
    let first = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "the grower never became a command of its own"
        );
        let seen = pool
            .members()
            .iter()
            .flat_map(|member| member.lock().unwrap().commands.clone())
            .find(|command| command.pid == grower);
        if let Some(command) = seen {
            break command;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        first.growth >= admission::GROWING,
        "a growing command read as idle on its first sample: {} bytes/s",
        first.growth
    );
}

/// A command paused on a pool that is full by accounting but never stalls
/// (an idle holder keeps its memory) is not left waiting for ever: after the
/// bounded wait it ends with the memory-stop reason, and the holder goes on.
#[cfg(target_os = "linux")]
#[test]
fn a_command_paused_on_a_full_pool_that_never_stalls_ends_after_the_bounded_wait() {
    let (mut a, mut b, _c, pool) = pressure(false, 300, 48, 0);
    // `grow`'s 300 MiB startup allocation can trigger a transient spike pause while
    // the pool still has room above `growth_room`; wait for a pause on a full pool
    // where admission cannot resume `grow` without freeing memory.
    until(
        "the newest growing command was not paused on a full pool",
        || {
            b.waiting("grow")
                && pool.room(&pool.members()).memory < admission::growth_room(pool.ceiling)
        },
    );
    settle(3);
    assert!(
        b.alive("grow") && b.waiting("grow"),
        "the pause ended before its bounded wait"
    );
    {
        let mut observation = b.domain.state.lock().unwrap();
        for entry in observation
            .admission
            .values_mut()
            .filter(|e| e.wait.is_some())
        {
            entry.since_ms = crate::session::unix_epoch_ms() - 61_000;
        }
    }
    until("the paused command stayed stopped with no outcome", || {
        !b.alive("grow")
    });
    b.assert_told("grow", "stopped this waiting command");
    // The failure names the limit that bound it and the room it left.
    b.assert_told("grow", "under the 1.5 GB shared ceiling");
    assert!(a.alive("big") && a.alive("idle") && a.root_alive() && b.root_alive());
}

/// The size in `notice` that follows `before`, in MB as the notice words it
/// (`size`: "147 MB", "1.5 GB").
#[cfg(target_os = "linux")]
fn size_after(notice: &str, before: &str) -> f64 {
    let mut words = notice
        .split_once(before)
        .unwrap_or_else(|| panic!("the notice has no {before:?}: {notice:?}"))
        .1
        .split_whitespace();
    let number = words
        .next()
        .and_then(|number| number.parse::<f64>().ok())
        .unwrap_or_else(|| panic!("no number after {before:?}: {notice:?}"));
    match words.next() {
        Some("GB") => number * 1024.0,
        Some("MB") => number,
        unit => panic!("no size unit after {before:?}: {unit:?} in {notice:?}"),
    }
}

/// A launch reservation, not what runs, keeps the paused command from
/// continuing: the pool is far from full by resident memory. The notice
/// carries the figures the decision used (what the command needs, what room
/// was left), so that a reader sees why it ended; resident memory against the
/// ceiling would show a pool that is not full.
#[cfg(target_os = "linux")]
#[test]
fn a_pause_held_by_a_launch_reservation_ends_with_the_room_and_need_that_decided() {
    let (a, mut b, _c, pool) = pressure(false, 300, 48, 0);
    until_paused_on_full_pool(
        "the newest growing command was not paused",
        &pool,
        &b,
        "grow",
    );
    pool.launches.lock().unwrap().insert(
        "binary".into(),
        super::launch::Reservation {
            memory: 1200 * MIB,
            writes: 0,
            volume: 1,
        },
    );
    // The largest command ends: resident memory is now far below the ceiling.
    unsafe { libc::kill(a.pid("big"), libc::SIGKILL) };
    settle(3);
    assert!(
        b.alive("grow") && b.waiting("grow"),
        "the reservation did not hold the paused command"
    );
    {
        let mut observation = b.domain.state.lock().unwrap();
        for entry in observation
            .admission
            .values_mut()
            .filter(|e| e.wait.is_some())
        {
            entry.since_ms = crate::session::unix_epoch_ms() - 61_000;
        }
    }
    until("the paused command stayed stopped with no outcome", || {
        !b.alive("grow")
    });
    let notice = b.told("grow");
    let need = size_after(&notice, "it still needs ");
    let left = size_after(&notice, "only ");
    assert!(
        left < need,
        "the notice does not explain the block: {notice:?}"
    );
    assert!(
        notice.contains("under the 1.5 GB shared ceiling"),
        "{notice:?}"
    );
    assert!(!notice.contains("MiB in use"), "{notice:?}");
    assert!(b.root_alive());
}

/// Starts a single shell with both sibling jobs (`big` and `grow`) running from the
/// start so `ProcessTree::effective` keeps them as separate commands, while holding
/// `grow`'s allocation until `big` has finished its 800 MiB startup allocation and
/// stands still (`resident >= 800 MiB && measured_growth == 0`), matching `pressure_in()`.
#[cfg(target_os = "linux")]
fn start_sibling_holder_and_grower(pool: &Arc<pool::Pool>) -> Workload {
    let jobs = "sh -c 'python3 \"$1/alloc.py\" 800 0 0 & echo $! > \"$1/big.pid.tmp\" && mv \"$1/big.pid.tmp\" \"$1/big.pid\"; python3 \"$1/grow.py\" 300 48 1000 \"$1/grow_go\" & echo $! > \"$1/grow.pid.tmp\" && mv \"$1/grow.pid.tmp\" \"$1/grow.pid\"; wait' sh \"$0\"";
    let workload = Workload::gated(domain(pool, "agent", false), &[("jobs", jobs.into())]);
    std::fs::write(
        workload.dir.join("grow.py"),
        format!(
            "{DIE_WITH_PARENT}import os,sys,time\nwhile not os.path.exists(sys.argv[4]): time.sleep(0.02)\n{ALLOC}"
        ),
    )
    .unwrap();
    workload.go(&["jobs"]);
    until("the sibling jobs did not start", || {
        std::fs::read_to_string(workload.dir.join("big.pid"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .is_some()
            && std::fs::read_to_string(workload.dir.join("grow.pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .is_some()
    });
    let big_pid = u32::try_from(workload.pid("big")).expect("the holder PID should be positive");
    until(
        "the holder never finished its 800 MiB startup allocation and stood still",
        || {
            workload
                .domain
                .state
                .lock()
                .unwrap()
                .commands
                .iter()
                .any(|command| {
                    command.pid == big_pid
                        && command.resident >= 800 * MIB
                        && command.measured_growth == 0
                })
        },
    );
    std::fs::write(workload.dir.join("grow_go"), "").unwrap();
    workload
}

/// The same shell, after one of its two jobs ended while the other was
/// paused: the shell runs one job now, but that job stays a command of its
/// own, with its wait. Were it folded back into the shell, its entry would
/// vanish stopped, nothing would ever continue it, and the shell's `wait`
/// would hang.
#[cfg(target_os = "linux")]
#[test]
fn a_paused_job_resumes_when_its_sibling_job_ends() {
    let pool = pool(1536);
    let mut workload = start_sibling_holder_and_grower(&pool);
    until_paused_on_full_pool("the growing job was not paused", &pool, &workload, "grow");
    // The shell's two jobs are two commands: the grower (the newest) is paused
    // where the pool is full, and the holder and the shell go on.
    assert!(
        workload.alive("big") && workload.alive("grow") && workload.alive("jobs"),
        "a job or its shell was ended where the growing job could wait"
    );
    assert!(workload.waiting("grow"), "the growing job was not paused");
    assert!(!workload.waiting("big"), "the idle holder was paused");
    unsafe { libc::kill(workload.pid("big"), libc::SIGKILL) };
    until_continued(
        "the paused job stayed stopped after its sibling ended, so its shell waits for ever",
        || workload.waiting("grow"),
    );
    assert!(
        workload.alive("grow") && workload.alive("jobs"),
        "the job or its shell was ended where room had freed"
    );
}

/// The same shell when a hot reload comes after the sibling ended: the next
/// program watches the shell with one job left and learns the boundary only
/// from the paused command it was handed. Without it the job folds into the
/// shell, and nothing continues the stopped process.
#[cfg(target_os = "linux")]
#[test]
fn a_paused_job_resumes_in_the_watch_a_hot_reload_starts_after_its_sibling_ended() {
    let pool = pool(1536);
    let mut workload = start_sibling_holder_and_grower(&pool);
    until_paused_on_full_pool("the growing job was not paused", &pool, &workload, "grow");
    // The previous program's end: what it hands over crosses as JSON, and its
    // watch does nothing from here, so nothing continues the job when its
    // sibling ends.
    let held: Vec<HeldCommand> =
        serde_json::from_slice(&serde_json::to_vec(&pool.held_commands()).unwrap()).unwrap();
    workload.domain.bind_key("hot-reload-previous");
    let _previous_program = control::pause_sampling_for_key("hot-reload-previous");
    unsafe { libc::kill(workload.pid("big"), libc::SIGKILL) };
    settle(2);
    assert!(workload.waiting("grow"), "nothing watched, yet it moved");

    // The next program: its own pool, and a watch of the same shell that sees
    // one job left.
    adopt_admission(held);
    let _next_program = workload.watched_again(domain(&self::pool(1536), "agent", false));
    until_continued(
        "the paused job stayed stopped in the watch started after its sibling ended",
        || workload.waiting("grow"),
    );
    assert!(
        workload.alive("grow") && workload.alive("jobs"),
        "the job or its shell was ended where room had freed"
    );
}

/// Pauses that outlived the bounded wait are ended only while room is still
/// missing for them: when a holder leaves and there is room for all of them,
/// the resume pass continues each, and none ends.
#[cfg(target_os = "linux")]
#[test]
fn overdue_pauses_continue_when_room_returned_for_all_of_them() {
    let pool = pool(1536);
    let holder = Workload::start(domain(&pool, "a", false), &[("big", 800, 0, 0)]);
    // The oldest heavy command is never paused: the growers start only once
    // the pool has seen the holder at its size, so the holder is that one.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !holder
        .domain
        .state
        .lock()
        .unwrap()
        .commands
        .iter()
        .any(|command| command.resident >= 700 * MIB)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the holder never reached its size"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // They grow from nothing, so the rate a pause records is their steady
    // one: a command that starts big reads as growing fast, and a pause
    // continues only with room to keep that rate for two seconds.
    let mut growers = Workload::start(
        domain(&pool, "b", false),
        &[("one", 0, 48, 1000), ("two", 0, 48, 1000)],
    );
    let both_paused = |growers: &Workload| growers.waiting("one") && growers.waiting("two");
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    while !both_paused(&growers) {
        assert!(
            std::time::Instant::now() < deadline,
            "the two growers were not both paused"
        );
        settle(1);
    }
    // Together they could not have grown back: only the holder's room frees.
    // The holder's watch is held at its last sample, which still counts `big`;
    // it samples again two seconds after the kill.
    holder.domain.bind_key("overdue-room-returned-holder");
    let held = control::pause_sampling_for_key("overdue-room-returned-holder");
    unsafe { libc::kill(holder.pid("big"), libc::SIGKILL) };
    std::thread::spawn(move || {
        settle(2);
        drop(held);
    });
    // Age the pauses only once the pool has seen the room return: the
    // growers' watches decide on the holder's last sample.
    let big = holder.pid("big") as u32;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while holder
        .domain
        .state
        .lock()
        .unwrap()
        .samples
        .iter()
        .any(|sample| sample.pid == big)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the holder's watch never saw its command go"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    {
        let mut observation = growers.domain.state.lock().unwrap();
        for entry in observation
            .admission
            .values_mut()
            .filter(|e| e.wait.is_some())
        {
            entry.since_ms = crate::session::unix_epoch_ms() - 61_000;
        }
    }
    until_continued("a paused command did not continue", || {
        growers.waiting("one") || growers.waiting("two")
    });
    assert!(
        growers.alive("one") && growers.alive("two"),
        "a paused command was ended where the room had returned for all of them"
    );
    assert!(growers.root_alive());
}

/// A released workload whose root ended: the tool shell that survived it is no
/// longer under the harness, yet the next program learns its job boundary from
/// the paused command it was handed, and continues that command with room.
#[cfg(target_os = "linux")]
#[test]
fn a_paused_job_of_a_released_workload_resumes_after_its_root_ended() {
    // Isolate process-wide OWNER_ENDS, released-job handover, and adopted
    // admission tables so a concurrent kernel-stop test calling
    // `end_owner(None, None)` cannot abort `workload.domain.release(...)`.
    crate::test_support::isolated_env_test!();
    let pool = pool(1536);
    let jobs = "sh -c 'python3 \"$1/alloc.py\" 800 0 0 & echo $! > \"$1/big.pid.tmp\" && mv \"$1/big.pid.tmp\" \"$1/big.pid\"; while [ ! -e \"$1/start_grow\" ]; do sleep 0.02; done; python3 \"$1/alloc.py\" 300 48 1000 & echo $! > \"$1/grow.pid.tmp\" && mv \"$1/grow.pid.tmp\" \"$1/grow.pid\"; wait' sh \"$0\"";
    let mut workload = Workload::run(domain(&pool, "agent", false), &[("jobs", jobs.into())]);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !workload.dir.join("big.pid").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the holder job did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Wait for `big` to finish its startup allocation before starting `grow`,
    // matching `pressure_in()` so `big`'s startup burst cannot race with `grow`.
    let jobs_pid = u32::try_from(workload.pid("jobs")).expect("the jobs PID should be positive");
    let big_pid = u32::try_from(workload.pid("big")).expect("the holder PID should be positive");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let ready = workload
            .domain
            .state
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|command| {
                (command.pid == jobs_pid || command.pid == big_pid)
                    && command.resident >= 800 * MIB
                    && command.measured_growth == 0
            });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the holder job never finished its startup allocation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(workload.dir.join("start_grow"), "").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !workload.dir.join("grow.pid").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the growing job did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    until("the growing job was not paused", || {
        workload.waiting("grow")
            && pool.room(&pool.members()).memory < admission::growth_room(pool.ceiling)
    });
    let held: Vec<HeldCommand> =
        serde_json::from_slice(&serde_json::to_vec(&pool.held_commands()).unwrap()).unwrap();

    // The previous program releases the workload and ends; the provider's
    // root exits and its tool shell is reparented outside the harness.
    let grow = workload.pid("grow");
    let session = "released-paused-room";
    let owner = SessionProcessOwner::Agent("released-paused-agent".into());
    workload.domain.bind_key("released-previous");
    let _previous_program = control::pause_sampling_for_key("released-previous");
    workload.domain.release(session, owner.clone(), None);
    workload.child.kill().unwrap();
    workload.child.wait().unwrap();
    unsafe { libc::kill(workload.pid("big"), libc::SIGKILL) };
    settle(2);
    assert!(workload.waiting("grow"), "nothing watched, yet it moved");
    let handed = serde_json::to_vec(&handover::hand_over_released())
        .and_then(|body| serde_json::from_slice::<Vec<handover::ReleasedJobs>>(&body))
        .unwrap()
        .into_iter()
        .filter(|jobs| jobs.pids().contains(&(grow as u32)))
        .collect::<Vec<_>>();
    assert_eq!(handed.len(), 1, "the released workload is handed over");
    registry()
        .lock()
        .unwrap()
        .retain(|_, state| !state.ptr_eq(&Arc::downgrade(&workload.domain.state)));

    adopt_admission(held);
    handover::adopt_released(handed);
    until(
        "the paused job of the released workload stayed stopped",
        || !workload.waiting("grow"),
    );
    assert!(
        workload.alive("grow") && workload.alive("jobs"),
        "the job or its shell was ended where room had freed"
    );
    stop_released(Some(session), Some(&owner));
}

#[cfg(target_os = "linux")]
#[test]
fn a_paused_job_of_a_released_workload_survives_concurrent_end_owner() {
    crate::test_support::isolated_env_test!();
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    struct StopGuard {
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }
    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_thread.load(Ordering::Relaxed) {
            // Simulate a concurrent kernel-stop test calling end_owner(None, None)
            // in the shared test process.
            super::end_owner(None, None);
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let _guard = StopGuard {
        stop,
        handle: Some(handle),
    };
    let runner = std::thread::Builder::new()
        .name(
            "runtime::process_resources::pressure_tests::a_paused_job_of_a_released_workload_resumes_after_its_root_ended"
                .into(),
        )
        .spawn(a_paused_job_of_a_released_workload_resumes_after_its_root_ended)
        .expect("spawn released-workload test thread");
    if let Err(payload) = runner.join() {
        std::panic::resume_unwind(payload);
    }
}

fn runaway_is_paused_before_the_line(cgroup: bool) {
    // 512 MiB/s: the PC-06 runaway.
    #[cfg(target_os = "linux")]
    let (mut a, mut b, mut c, pool) = pressure(cgroup, 0, 512, 0);
    #[cfg(not(target_os = "linux"))]
    let (mut a, mut b, mut c, pool) = pressure(cgroup, 0, 512, 4);
    #[cfg(target_os = "linux")]
    {
        let mut paused_since: Option<std::time::Instant> = None;
        until_or(
            || {
                if b.waiting("grow") {
                    let since = *paused_since.get_or_insert_with(std::time::Instant::now);
                    since.elapsed() >= Duration::from_secs(3)
                } else {
                    paused_since = None;
                    false
                }
            },
            || {
                format!(
                    "the fast runaway kept running ({})",
                    pool_memory_summary(&pool)
                )
            },
        );
    }
    assert!(
        b.alive("grow"),
        "the runaway was stopped where it could wait"
    );
    #[cfg(target_os = "linux")]
    assert!(b.waiting("grow"), "the fast runaway kept running");
    assert!(
        b.root_alive() && b.alive("idle"),
        "the runaway's owner lost more than the command"
    );
    assert!(a.alive("big") && a.alive("idle") && a.root_alive());
    assert!(c.alive("small"));
    #[cfg(target_os = "linux")]
    if cgroup {
        let budget = pool.budget().unwrap();
        let events = std::fs::read_to_string(budget.path().join("memory.events")).unwrap();
        assert!(
            events.lines().any(|line| line == "oom_kill 0"),
            "the OOM killer acted before the controller: {events}"
        );
    }
    let _ = pool;
}

#[cfg(unix)]
#[test]
fn a_fast_runaway_is_paused_and_nothing_is_stopped() {
    runaway_is_paused_before_the_line(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn a_fast_runaway_is_paused_before_the_oom_killer() {
    runaway_is_paused_before_the_line(true);
}

fn owner_cap(cgroup: bool) {
    let pool = super::tests::roomy();
    let prepared = if cgroup {
        PreparedDomain::in_pool("capped", Some(128 * MIB), pool).unwrap()
    } else {
        PreparedDomain::watchdog("capped", Some(128 * MIB), pool)
    };
    let mut capped = Workload::start(prepared, &[("idle", 0, 0, 0), ("grow", 0, 64, 400)]);
    until("the command over the owner's cap kept running", || {
        !capped.alive("grow")
    });
    capped.assert_told(
        "grow",
        "stopped this command at its owner-set memory cap of 128 MiB",
    );
    assert!(
        capped.root_alive() && capped.alive("idle"),
        "the cap stopped more than one command"
    );
    assert_eq!(capped.domain.memory_limit_bytes(), None);
}

#[cfg(unix)]
#[test]
fn an_owner_set_cap_stops_one_command_of_that_owner() {
    owner_cap(false);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn an_owner_set_cap_stops_one_command_of_that_owner_in_its_cgroup() {
    owner_cap(true);
}

/// A slowly growing command takes a one-off 500 MiB burst after several
/// samples: the pause it earned does not ask
/// for room to keep growing at the spike's rate. It continues with the room
/// there is and is not ended.
#[cfg(target_os = "linux")]
#[test]
fn a_startup_spike_does_not_keep_a_slow_grower_paused() {
    let pool = pool(1536);
    let mut holder = Workload::gated(
        domain(&pool, "holder", false),
        &[("hold", "python3 \"$0/hold.py\" \"$0/room\"".into())],
    );
    std::fs::write(holder.dir.join("hold.py"), format!(
        "{DIE_WITH_PARENT}import os,time\na=bytearray(500*1048576); b=bytearray(300*1048576)\nwhile not os.path.exists(sys.argv[1]): time.sleep(0.05)\ndel a\ntime.sleep(60)"
    )).unwrap();
    holder.go(&["hold"]);
    settle(1);
    let mut grower = Workload::gated(
        domain(&pool, "grower", false),
        &[("grow", "python3 \"$0/grow.py\" \"$0/burst\"".into())],
    );
    std::fs::write(grower.dir.join("grow.py"), format!(
        "{DIE_WITH_PARENT}import os,time\nb=[bytearray(100*1048576)]\nwhile not os.path.exists(sys.argv[1]):\n b.append(bytearray(1048576)); time.sleep(0.25)\nb.append(bytearray(500*1048576))\nfor _ in range(120):\n b.append(bytearray(1048576)); time.sleep(0.25)"
    )).unwrap();
    grower.go(&["grow"]);
    settle(3);
    std::fs::write(grower.dir.join("burst"), "").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !grower.waiting("grow") {
        assert!(
            std::time::Instant::now() < deadline,
            "the burst never caused a pause"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Enough room for slow growth, but not for another burst every sample.
    std::fs::write(holder.dir.join("room"), "").unwrap();
    until_continued(
        "the pause kept the burst's rate and never continued",
        || grower.waiting("grow"),
    );
    assert!(
        holder.alive("hold") && grower.alive("grow"),
        "a command was ended"
    );
}

/// A command that grows fast all along keeps the rate it was paused at: it
/// needs room for that growth, stays stopped (a stopped process measures none
/// and is not paused again and again) and ends after 60 s naming what it needs.
#[cfg(target_os = "linux")]
#[test]
fn a_steady_fast_grower_stays_paused_once_and_ends_with_the_reason() {
    crate::test_support::isolated_env_test!();
    take_wait_events();
    const RATE: u64 = 200;
    let pool = pool(1536);
    let holder = Workload::gated(
        domain(&pool, "a", false),
        &[
            ("big", "python3 \"$0/holder.py\" \"$0/pressure\"".into()),
            ("idle", "python3 \"$0/alloc.py\" 0 0 0".into()),
        ],
    );
    std::fs::write(holder.dir.join("holder.py"), format!(
        "{DIE_WITH_PARENT}import os,time\nheld=[bytearray(100*1048576)]\nwhile not os.path.exists(sys.argv[1]): time.sleep(0.02)\nheld.append(bytearray(700*1048576))\ntime.sleep(60)"
    )).unwrap();
    holder.go(&["big", "idle"]);
    let holder_pid = u32::try_from(holder.pid("big")).expect("the holder PID should be positive");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let ready = {
            let observed = holder.domain.state.lock().unwrap();
            observed.admission.contains_key(&holder_pid)
                && observed.commands.iter().any(|command| {
                    command.pid == holder_pid
                        && command.resident >= 100 * MIB
                        && command.measured_growth == 0
                })
        };
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the initial holder was never sampled"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let _c = Workload::start(domain(&pool, "c", false), &[("small", 20, 0, 0)]);
    let mut b = Workload::start(
        domain(&pool, "b", false),
        &[("idle", 0, 0, 0), ("grow", 100, RATE, 1000)],
    );
    // Observe a real steady-rate window before another owner applies pressure.
    let grower_pid = u32::try_from(b.pid("grow")).expect("the grower PID should be positive");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let ready = b
            .domain
            .state
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|command| {
                command.pid == grower_pid
                    && command.resident >= 300 * MIB
                    && (RATE * 3 * MIB / 4..=RATE * 5 * MIB / 4).contains(&command.steady_growth)
                    && command.measured_growth >= admission::GROWING
            });
        if ready && !b.waiting("grow") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the grower never established its steady rate"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Start observing waits once startup has established the test's steady phase.
    take_wait_events();
    std::fs::write(holder.dir.join("pressure"), "").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !b.waiting("grow") {
        assert!(
            std::time::Instant::now() < deadline,
            "the added holder never caused pressure"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(b.waiting("grow"), "the fast grower was not paused");
    settle(3);
    assert!(
        b.waiting("grow"),
        "the paused grower continued without room"
    );
    let began = take_wait_events()
        .into_iter()
        .filter(|event| matches!(event.change, WaitChange::Began))
        .count();
    assert_eq!(began, 1, "the grower was paused {began} times");
    {
        let mut observation = b.domain.state.lock().unwrap();
        for entry in observation
            .admission
            .values_mut()
            .filter(|e| e.wait.is_some())
        {
            entry.since_ms = crate::session::unix_epoch_ms() - 61_000;
        }
    }
    until("the paused grower stayed stopped for ever", || {
        !b.alive("grow")
    });
    b.assert_told("grow", "it still needs ");
}

/// The kernel's own pool acts on what the machine reports, not on its own
/// accounting of resident bytes: a pool full by that accounting while the
/// machine has memory pauses and stops nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_pool_full_by_accounting_alone_pauses_nothing_while_the_machine_has_memory() {
    let pool =
        Arc::new(pool::Pool::new(1536 * MIB, true).with_machine_pressure(Box::new(|| false)));
    // The grower passes the pool's pressure line about 5 s in; 10 s is where
    // the same fixture with machine pressure has already paused it.
    let (mut a, mut b, mut c, _pool) = pressure_in(pool, false, 300, 48, 10);
    assert!(
        !b.waiting("grow"),
        "a command was paused with no pressure on the machine"
    );
    assert!(
        a.alive("big") && a.alive("idle") && b.alive("grow") && c.alive("small"),
        "a command was stopped with no pressure on the machine"
    );
    assert!(a.root_alive() && b.root_alive() && c.root_alive());
}

/// Accounting cgroups must not manufacture pressure or throttles while the
/// host has headroom, even when their observed charge exceeds the old pool.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn resset_accounting_cgroup_does_not_limit_a_healthy_host() {
    let pool =
        Arc::new(pool::Pool::new(1536 * MIB, true).with_machine_pressure(Box::new(|| false)));
    let (mut a, mut b, mut c, pool) = pressure_in(pool, true, 300, 48, 10);
    let budget = pool.budget().unwrap();
    assert!(
        std::fs::read_to_string(budget.path().join("memory.max"))
            .unwrap()
            .trim()
            .parse::<u64>()
            .is_ok(),
        "runs/memory.max starts bounded while memory protection is on"
    );
    assert_eq!(
        std::fs::read_to_string(budget.path().join("memory.high"))
            .unwrap()
            .trim(),
        "max"
    );
    assert_eq!(
        std::fs::read_to_string(budget.path().join("memory.swap.max"))
            .unwrap()
            .trim(),
        "0"
    );
    let cpu_delegated = budget
        .path()
        .parent()
        .and_then(|parent| std::fs::read_to_string(parent.join("cgroup.subtree_control")).ok())
        .is_some_and(|controllers| controllers.split_whitespace().any(|name| name == "cpu"));
    assert_eq!(
        std::fs::read_to_string(budget.path().join("cpu.weight"))
            .unwrap()
            .trim(),
        if cpu_delegated { "10" } else { "100" }
    );
    pool.configure(crate::config::ResourceProtection {
        memory: false,
        ..Default::default()
    });
    assert_eq!(
        std::fs::read_to_string(budget.path().join("memory.max"))
            .unwrap()
            .trim(),
        "max"
    );
    pool.configure(crate::config::ResourceProtection::default());
    assert!(
        std::fs::read_to_string(budget.path().join("memory.max"))
            .unwrap()
            .trim()
            .parse::<u64>()
            .is_ok(),
        "re-enabling memory protection restores bounded runs/memory.max"
    );
    assert!(!b.waiting("grow"));
    assert!(a.alive("big") && b.alive("grow") && c.alive("small"));
}

#[cfg(target_os = "linux")]
#[test]
fn resset_memory_off_never_pauses_and_releases_a_live_paused_command() {
    let pool = pool(1536);
    let (mut a, mut b, mut c, pool) = pressure_in(pool, false, 300, 48, 0);
    until_paused_on_full_pool(
        "fixture must reach real admission SIGSTOP",
        &pool,
        &b,
        "grow",
    );
    pool.configure(crate::config::ResourceProtection {
        memory: false,
        ..Default::default()
    });
    until("memory off left a live command stopped", || {
        !b.waiting("grow")
    });
    settle(4);
    assert!(!b.waiting("grow"), "memory off allowed a fresh SIGSTOP");
    assert!(a.alive("big") && b.alive("grow") && c.alive("small"));
}

#[cfg(target_os = "linux")]
#[test]
fn resset_memory_off_disables_an_explicit_owner_cap() {
    let pool = pool(512);
    pool.configure(crate::config::ResourceProtection {
        memory: false,
        ..Default::default()
    });
    let mut work = Workload::start(
        PreparedDomain::watchdog("off-cap", Some(32 * MIB), pool),
        &[("big", 128, 0, 0)],
    );
    settle(3);
    assert!(work.alive("big"));
    assert_eq!(work.domain.memory_limit_bytes(), None);
}

/// Read syscalls the calling thread has made so far (Linux task I/O accounting).
#[cfg(target_os = "linux")]
fn reads_by_this_thread() -> Option<u64> {
    std::fs::read_to_string("/proc/thread-self/io")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("syscr:"))?
        .trim()
        .parse()
        .ok()
}

/// Every watch asks the pool about every unit on each tick, so a room of N
/// idle agents read N units' counters N times per tick (about 90 000 file reads
/// a second with 148 watches). The counters of a unit are read once per
/// interval for all of them.
#[cfg(target_os = "linux")]
#[test]
fn a_units_counters_are_read_once_per_interval_however_many_watches_ask() {
    let scratch = std::env::temp_dir().join(format!("chariox-counters-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let pool = pool::Pool::new(64 * 1024 * MIB, false);
    let mut members = Vec::new();
    for unit in 0..40 {
        let leaf = scratch.join(format!("unit-{unit}")).join("leaf");
        std::fs::create_dir_all(&leaf).unwrap();
        let unit_dir = leaf.parent().unwrap();
        std::fs::write(unit_dir.join("memory.current"), "1048576\n").unwrap();
        std::fs::write(
            unit_dir.join("memory.stat"),
            "anon 1048576\nfile 0\nshmem 0\n",
        )
        .unwrap();
        members.push(Arc::new(Mutex::new(Observation {
            unit: format!("unit-{unit}"),
            in_cgroup: true,
            cgroup: Some(leaf),
            ..Observation::default()
        })));
    }
    let Some(before) = reads_by_this_thread() else {
        eprintln!("task I/O accounting is off here; the read count cannot be taken");
        return;
    };
    // 40 watches' ticks inside one interval: 40 asks about each of 40 units.
    for _ in 0..40 {
        pool.room(&members);
    }
    let reads = reads_by_this_thread().unwrap() - before;
    let _ = std::fs::remove_dir_all(&scratch);
    // One round of reads for the 40 units is a few hundred read calls; asking
    // every unit on every one of the 40 ticks is thousands.
    assert!(
        reads < 1_000,
        "40 asks about 40 units made {reads} read calls; they are meant to share one round"
    );
}
