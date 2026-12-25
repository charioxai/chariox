//! The process boundary is the last shutdown deadline: cancelling an async
//! future cannot stop a blocking syscall or a subsystem's synchronous Drop.
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A stop (or restart) abandons what has not finished after this long.
pub const SHUTDOWN_BUDGET: Duration = Duration::from_secs(10);
static WATCHDOG: OnceLock<Arc<Shared>> = OnceLock::new();
static STOPPING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static STOP_CANCELS: Cell<bool> = const { Cell::new(false) };
    #[cfg(any(test, feature = "test-support"))]
    static STOPPING_HERE: Cell<bool> = const { Cell::new(false) };
    #[cfg(any(test, feature = "test-support"))]
    static STOPPING_SIGNAL: std::cell::RefCell<Option<Arc<AtomicBool>>> = const { std::cell::RefCell::new(None) };
}

/// Held by a blocking job that must end when the kernel stops, not outlive it.
pub struct StopCancels(());

/// Work on this thread that polls [`cancelled`] ends once shutdown begins.
/// Background discovery opts in; a state-changing job such as a Git push does not.
pub fn stop_cancels_this_thread() -> StopCancels {
    STOP_CANCELS.with(|flag| flag.set(true));
    StopCancels(())
}

impl Drop for StopCancels {
    fn drop(&mut self) {
        STOP_CANCELS.with(|flag| flag.set(false));
    }
}

/// True for a job holding [`StopCancels`] once the kernel has begun to stop.
pub fn cancelled() -> bool {
    STOP_CANCELS.with(Cell::get) && in_progress()
}

/// True once the kernel process has begun shutting down (or reloading).
pub fn in_progress() -> bool {
    STOPPING.load(Ordering::Acquire) || stopping_here()
}

#[cfg(any(test, feature = "test-support"))]
fn stopping_here() -> bool {
    STOPPING_HERE.with(Cell::get)
        || STOPPING_SIGNAL.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
        })
}

#[cfg(not(any(test, feature = "test-support")))]
fn stopping_here() -> bool {
    false
}

/// Shutdown begins on this thread only, so tests of other jobs are unaffected.
#[cfg(any(test, feature = "test-support"))]
pub fn stop_begins_on_this_thread() {
    STOPPING_HERE.with(|flag| flag.set(true));
}

/// Installs an external test trigger that simulates shutdown starting on this thread
/// while a blocking call is already in flight.
#[cfg(any(test, feature = "test-support"))]
pub struct StopSignalGuard(Option<Arc<AtomicBool>>);

#[cfg(any(test, feature = "test-support"))]
pub fn stop_signal_for_this_thread(signal: Arc<AtomicBool>) -> StopSignalGuard {
    let previous = STOPPING_SIGNAL.with(|slot| slot.borrow_mut().replace(signal));
    StopSignalGuard(previous)
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for StopSignalGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        STOPPING_SIGNAL.with(|slot| *slot.borrow_mut() = previous);
    }
}

struct State {
    started: Option<Instant>,
    reload: bool,
    stage: &'static str,
    finished: bool,
    blocking: BTreeMap<&'static str, usize>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

/// Installed by the executable, rather than library users with their own runtime.
pub struct ShutdownWatchdog {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

impl ShutdownWatchdog {
    pub fn install() -> std::io::Result<Self> {
        let watchdog = Self::start(SHUTDOWN_BUDGET)?;
        assert!(WATCHDOG.set(watchdog.shared.clone()).is_ok());
        Ok(watchdog)
    }

    fn start(budget: Duration) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                started: None,
                reload: false,
                stage: "outside event waits",
                finished: false,
                blocking: BTreeMap::new(),
            }),
            changed: Condvar::new(),
        });
        let watching = shared.clone();
        let thread = std::thread::Builder::new()
            .name("kernel-shutdown".into())
            .spawn(move || watch(watching, budget))?;
        Ok(Self { shared, thread })
    }

    /// Call only after runtime teardown and the final log flush.
    pub fn finish(self, runtime_abandoned: bool) {
        let message = {
            let state = self.shared.state.lock().expect("shutdown state");
            state.started.map(|started| {
                let abandoned = if runtime_abandoned {
                    blocking_names(&state)
                } else {
                    "none".into()
                };
                format!(
                    "kernel shutdown complete in {} ms; abandoned: {abandoned}",
                    started.elapsed().as_millis()
                )
            })
        };
        if let Some(message) = message {
            eprintln!("{message}");
        }
        let mut state = self.shared.state.lock().expect("shutdown state");
        state.finished = true;
        self.shared.changed.notify_one();
        drop(state);
        let _ = self.thread.join();
    }
}

pub fn begin() {
    if let Some(shared) = WATCHDOG.get() {
        STOPPING.store(true, Ordering::Release);
        let mut state = shared.state.lock().expect("shutdown state");
        state.started.get_or_insert_with(Instant::now);
        shared.changed.notify_one();
        drop(state);
        // The deadline is armed: from here no process starts. A spawn already
        // handed to the spawn owner still runs, into its run, which the stop
        // or its deadline ends.
        crate::process_spawn::close();
    }
}

/// The kernel stops for a planned hot reload, which has already passed its
/// safe point: running agent turns are being handed over, and abandoning them
/// would interrupt every agent. The stop budget does not apply; the reload's
/// caller owns its deadline. A stage that outlasts the stop budget is logged.
pub fn begin_hot_reload() {
    if let Some(shared) = WATCHDOG.get() {
        STOPPING.store(true, Ordering::Release);
        let mut state = shared.state.lock().expect("shutdown state");
        state.reload = true;
        state.started.get_or_insert_with(Instant::now);
        shared.changed.notify_one();
    }
}

/// A stop signal during a hot reload: the reload ends as a stop does, within the stop budget
/// counted from this request, so the supervisor that asked for it sees the kernel exit.
pub fn reload_becomes_stop() {
    if let Some(shared) = WATCHDOG.get() {
        shared.become_stop();
    }
}

impl Shared {
    fn become_stop(&self) {
        let mut state = self.state.lock().expect("shutdown state");
        state.reload = false;
        state.started = Some(Instant::now());
        self.changed.notify_one();
    }
}

/// Fixed subsystem labels only: shutdown diagnostics never contain user data.
pub fn stage(name: &'static str) {
    if let Some(shared) = WATCHDOG.get() {
        shared.state.lock().expect("shutdown state").stage = name;
        // A slow hot reload names each stage it then waits in.
        shared.changed.notify_one();
    }
}

struct BlockingJob {
    shared: Arc<Shared>,
    name: &'static str,
}

impl Drop for BlockingJob {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().expect("shutdown state");
        if let Some(count) = state.blocking.get_mut(self.name) {
            *count -= 1;
            if *count == 0 {
                state.blocking.remove(self.name);
            }
        }
    }
}

/// Retain the subsystem label until blocking work really stops, including
/// after its async caller has been cancelled during shutdown.
pub fn spawn_blocking<T: Send + 'static>(
    name: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let job = WATCHDOG.get().map(|shared| {
        *shared
            .state
            .lock()
            .expect("shutdown state")
            .blocking
            .entry(name)
            .or_default() += 1;
        BlockingJob {
            shared: shared.clone(),
            name,
        }
    });
    tokio::task::spawn_blocking(move || {
        let _job = job;
        work()
    })
}

fn blocking_names(state: &State) -> String {
    if state.blocking.is_empty() {
        "untracked runtime work".into()
    } else {
        state
            .blocking
            .keys()
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Standard error, without waiting on a reader that does not read.
fn write_without_waiting(message: &str) {
    #[cfg(unix)]
    // SAFETY: standard error and a buffer that outlives the calls. The flag
    // stays set: the process ends right after.
    unsafe {
        let flags = libc::fcntl(libc::STDERR_FILENO, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(libc::STDERR_FILENO, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        libc::write(libc::STDERR_FILENO, message.as_ptr().cast(), message.len());
    }
    #[cfg(not(unix))]
    eprint!("{message}");
}

fn watch(shared: Arc<Shared>, budget: Duration) {
    let mut state = shared.state.lock().expect("shutdown state");
    let mut reload_slow_reported: Option<&'static str> = None;
    loop {
        if state.finished {
            return;
        }
        if let Some(started) = state.started {
            let remaining = budget.saturating_sub(started.elapsed());
            if remaining.is_zero() && state.reload {
                // Never abandon the agents of a planned reload: say what it waits for, at each
                // stage it reaches, so a reload that never ends shows where it stopped.
                if reload_slow_reported != Some(state.stage) {
                    reload_slow_reported = Some(state.stage);
                    let (stage, tasks) = (state.stage, blocking_names(&state));
                    let waited = started.elapsed().as_millis();
                    eprintln!("kernel hot reload is still handing over after {waited} ms at {stage}; outstanding blocking jobs: {tasks}; it keeps waiting");
                }
                state = shared.changed.wait(state).expect("shutdown wait");
                continue;
            }
            if remaining.is_zero() {
                let stage = state.stage;
                let tasks = blocking_names(&state);
                drop(state);
                // The regular logger may itself be blocked on its sink, and
                // so may standard error: the diagnostic never waits.
                write_without_waiting(&format!("kernel shutdown budget exhausted after {} ms; abandoning {stage} and remaining shutdown work; outstanding blocking jobs: {tasks}; ending every provider process and the kernel\n", budget.as_millis()));
                // The abandoned cleanup would have ended the providers; nothing
                // else does when only this process is stopped. One write ends
                // every run and this process (`runtime::containment`).
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                crate::runtime::containment::end_everything();
                std::process::exit(0);
            }
            (state, _) = shared
                .changed
                .wait_timeout(state, remaining)
                .expect("shutdown wait");
        } else {
            state = shared.changed.wait(state).expect("shutdown wait");
        }
    }
}

/// A test re-runs itself as a child process that starts provider processes and
/// is then exited by the stop deadline; the test checks what outlived it.
#[cfg(all(test, target_os = "linux"))]
pub mod deadline_exit_test {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const PID_FILE: &str = "CHARIOX_DEADLINE_EXIT_PID_FILE";
    /// Each provider process the test starts sleeps this long; only those are killed by the test.
    const SLEEP: &str = "301";
    /// The session leader records itself, then starts a job in a group of its own
    /// (a terminal's foreground job) that records itself too.
    pub const LEADER_WITH_FOREGROUND_JOB: &str = "echo $$ >> \"$0\"; python3 -c 'import os, sys, time; os.setpgid(0, 0); open(sys.argv[1], \"a\").write(str(os.getpid()) + \"\\n\"); time.sleep(301)' \"$0\" & exec sleep 301";
    pub const LEADER: &str = "echo $$ >> \"$0\"; exec sleep 301";
    /// Starts a helper in a session of its own on the first line of its stdin,
    /// then exits once its stdin closes.
    pub const LAUNCHER_OF_A_HELPER: &str = "read _; python3 -c 'import os, sys, time; os.setsid(); open(sys.argv[1], \"a\").write(str(os.getpid()) + \"\\n\"); time.sleep(301)' \"$0\" & read _";

    /// Set only in the re-run child: where its provider processes write their
    /// PIDs. The child is a kernel of its own: the run it was started in is its
    /// cgroup, which its deadline ends.
    pub fn pid_file() -> Option<PathBuf> {
        let pid_file = std::env::var_os(PID_FILE).map(PathBuf::from)?;
        crate::runtime::containment::establish().expect("the test kernel's own cgroup");
        Some(pid_file)
    }

    fn pids(pid_file: &Path) -> Vec<i32> {
        std::fs::read_to_string(pid_file)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect()
    }

    /// In the child: returns once `count` provider processes run.
    pub fn wait_for_providers(pid_file: &Path, count: usize) {
        let started = Instant::now();
        while pids(pid_file).len() < count {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "providers did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// In the child: once `count` provider processes run, the stop's deadline exits it.
    pub fn exit_at_the_deadline(pid_file: &Path, count: usize) -> ! {
        wait_for_providers(pid_file, count);
        deadline()
    }

    /// As `exit_at_the_deadline`, with only `free` descriptors left to the
    /// kernel when the deadline comes.
    pub fn exit_at_the_deadline_with_free_descriptors(
        pid_file: &Path,
        count: usize,
        free: usize,
    ) -> ! {
        wait_for_providers(pid_file, count);
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        limit.rlim_cur = limit.rlim_cur.min(256);
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
        let mut files = Vec::new();
        while let Ok(file) = std::fs::File::open("/dev/null") {
            files.push(file);
        }
        files.truncate(files.len().saturating_sub(free));
        let left = std::fs::File::open("/dev/null").map(|_| ()).is_ok();
        assert_eq!(left, free > 0, "{free} free descriptors were asked for");
        let _held = files;
        deadline()
    }

    fn deadline() -> ! {
        let watchdog = super::ShutdownWatchdog::start(Duration::from_millis(100)).unwrap();
        let mut state = watchdog.shared.state.lock().unwrap();
        state.started = Some(Instant::now());
        state.stage = "provider sessions";
        watchdog.shared.changed.notify_one();
        drop(state);
        std::thread::sleep(Duration::from_secs(30));
        panic!("the watchdog did not exit");
    }

    /// Runs test `name` as that child and returns the provider PIDs still running
    /// after it exited (ended in the end, by their exact PID) with its diagnostic.
    pub fn run(name: &str, count: usize) -> (Vec<i32>, String) {
        use std::os::unix::process::ExitStatusExt;
        let root = crate::test_support::TestWorktree::new("deadline-exit");
        let pid_file = root.path().join("provider-pids");
        // The child kernel's cgroup: a run of this one, so its deadline ends
        // only what it started.
        let kernel = crate::runtime::process_resources::Run::new("deadline-exit-test").unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name, "--nocapture"])
            .env(PID_FILE, &pid_file)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        kernel.join(&mut command);
        let output = command.spawn().unwrap().wait_with_output().unwrap();
        drop(kernel);
        let diagnostic = String::from_utf8_lossy(&output.stderr).into_owned();
        // One write ended the child kernel with all it started.
        assert_eq!(output.status.signal(), Some(libc::SIGKILL), "{diagnostic}");
        assert!(
            diagnostic.contains("ending every provider process and the kernel"),
            "{diagnostic}"
        );
        let pids = pids(&pid_file);
        assert_eq!(pids.len(), count, "{diagnostic}");
        // Ended means gone, or a zombie its new parent has yet to reap.
        let running = |pid: i32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
            })
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while pids.iter().any(|pid| running(*pid)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let survivors: Vec<_> = pids.into_iter().filter(|pid| running(*pid)).collect();
        for pid in &survivors {
            let ours = std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| {
                cmdline.split(|byte| *byte == 0).any(|argument| {
                    argument == SLEEP.as_bytes() || argument.ends_with(b"time.sleep(301)")
                })
            });
            if ours {
                // The exact provider process this test's child started.
                unsafe { libc::kill(*pid, libc::SIGKILL) };
            }
        }
        (survivors, diagnostic)
    }

    /// Runs test `name` as a child kernel that ends on its own; returns its
    /// diagnostic.
    pub fn run_to_completion(name: &str) -> String {
        let kernel = crate::runtime::process_resources::Run::new("stop-test").unwrap();
        let root = crate::test_support::TestWorktree::new("stop-test");
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name, "--nocapture"])
            .env(PID_FILE, root.path().join("provider-pids"))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        kernel.join(&mut command);
        let output = command.spawn().unwrap().wait_with_output().unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{diagnostic}");
        diagnostic
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_deadline_exits_even_when_the_main_thread_is_blocked() {
        const CHILD: &str = "CHARIOX_SHUTDOWN_WATCHDOG_TEST";
        if std::env::var_os(CHILD).is_some() {
            let watchdog = ShutdownWatchdog::start(Duration::from_millis(100)).unwrap();
            let mut state = watchdog.shared.state.lock().unwrap();
            state.started = Some(Instant::now());
            state.stage = "Files blocking writer";
            watchdog.shared.changed.notify_one();
            drop(state);
            std::thread::sleep(Duration::from_secs(30));
            panic!("the watchdog did not exit");
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shutdown::tests::shutdown_deadline_exits_even_when_the_main_thread_is_blocked",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(
            diagnostic.contains("abandoning Files blocking writer"),
            "{diagnostic}"
        );
    }

    /// The deadline exit skips the cleanup that ends providers; under systemd
    /// `KillMode=process` nothing else ends a provider in its own session, nor
    /// a terminal's foreground job in another group of that session.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_deadline_exit_ends_the_provider_processes_started_before_the_stop() {
        const NAME: &str =
            "shutdown::tests::the_deadline_exit_ends_the_provider_processes_started_before_the_stop";
        if let Some(pid_file) = deadline_exit_test::pid_file() {
            let request = crate::provider::LaunchProviderRequest::new(
                "s", "claude", "claude", "default", "sonnet",
            );
            let run = crate::provider::RuntimeProviderRun::new(
                "started-before-stop",
                &request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "started-before-stop".into(),
                    pty_target: None,
                    pty_program: Some("/bin/sh".into()),
                    pty_args: vec![
                        "-c".into(),
                        deadline_exit_test::LEADER_WITH_FOREGROUND_JOB.into(),
                        pid_file.to_string_lossy().into_owned(),
                    ],
                    pty_env: Default::default(),
                    pty_env_remove: vec![],
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            let store = crate::provider::ProviderProcessServiceStore::new(
                crate::provider::ProviderProcessService::new(),
            );
            store.write().insert_run_for_test(run.clone());
            store.initialize_runtime(&run).unwrap();
            deadline_exit_test::exit_at_the_deadline(&pid_file, 2);
        }
        let (survivors, diagnostic) = deadline_exit_test::run(NAME, 2);
        assert!(
            survivors.is_empty(),
            "{survivors:?} outlived the deadline exit: {diagnostic}"
        );
    }

    #[test]
    fn a_hot_reload_is_never_abandoned_by_the_stop_budget() {
        const CHILD: &str = "CHARIOX_RELOAD_WATCHDOG_TEST";
        if std::env::var_os(CHILD).is_some() {
            let watchdog = ShutdownWatchdog::start(Duration::from_millis(100)).unwrap();
            let mut state = watchdog.shared.state.lock().unwrap();
            state.started = Some(Instant::now());
            state.reload = true;
            state.stage = "provider sessions";
            watchdog.shared.changed.notify_one();
            drop(state);
            // Well past the stop budget: the process must still be here, and a later
            // stage it waits in is named too.
            std::thread::sleep(Duration::from_millis(400));
            watchdog.shared.state.lock().unwrap().stage = "provider history";
            watchdog.shared.changed.notify_one();
            std::thread::sleep(Duration::from_millis(400));
            eprintln!("still-running-after-stop-budget");
            watchdog.finish(false);
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shutdown::tests::a_hot_reload_is_never_abandoned_by_the_stop_budget",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{diagnostic}");
        assert!(
            diagnostic.contains("still-running-after-stop-budget"),
            "{diagnostic}"
        );
        assert!(
            diagnostic.contains("hot reload is still handing over"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("at provider sessions"), "{diagnostic}");
        assert!(diagnostic.contains("at provider history"), "{diagnostic}");
        assert!(!diagnostic.contains("abandoning"), "{diagnostic}");
    }

    #[test]
    fn a_stop_signal_during_a_hot_reload_ends_it_within_the_stop_budget() {
        const CHILD: &str = "CHARIOX_RELOAD_STOP_WATCHDOG_TEST";
        if std::env::var_os(CHILD).is_some() {
            let watchdog = ShutdownWatchdog::start(Duration::from_millis(200)).unwrap();
            let mut state = watchdog.shared.state.lock().unwrap();
            state.started = Some(Instant::now());
            state.reload = true;
            state.stage = "kernel browser";
            watchdog.shared.changed.notify_one();
            drop(state);
            // The reload outlasts the stop budget and keeps waiting, as on 20A7 (11-29 07:11Z).
            std::thread::sleep(Duration::from_millis(600));
            eprintln!("stop-requested");
            watchdog.shared.become_stop();
            std::thread::sleep(Duration::from_secs(30));
            panic!("the stop did not end the hot reload");
        }
        let started = Instant::now();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shutdown::tests::a_stop_signal_during_a_hot_reload_ends_it_within_the_stop_budget",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{diagnostic}");
        assert!(started.elapsed() < Duration::from_secs(20), "{diagnostic}");
        let stop = diagnostic.find("stop-requested").expect(&diagnostic);
        assert!(
            diagnostic[stop..].contains("abandoning kernel browser"),
            "{diagnostic}"
        );
        assert!(
            diagnostic.contains("ending every provider process and the kernel"),
            "{diagnostic}"
        );
    }

    #[test]
    fn completed_shutdown_disarms_the_deadline() {
        let watchdog = ShutdownWatchdog::start(Duration::from_millis(1)).unwrap();
        watchdog.finish(false);
    }
}
