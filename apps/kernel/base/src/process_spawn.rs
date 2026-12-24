//! Long-lived children must belong to the kernel process, not a temporary caller.
use crate::runtime::bounded_process::BoundedChildExt as _;
use crate::runtime::process_resources::Run;
use portable_pty::{CommandBuilder, SlavePty};
use std::io;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(all(test, target_os = "linux"))]
#[path = "process_spawn_tests.rs"]
mod tests;

/// Kernel workloads must be killable without lowering a positive service policy.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    make_killable(&mut command);
    command
}

pub fn async_command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    command(program).into()
}

fn make_killable(command: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // A child inherits the kernel's own adjustment, so only a negative one
        // needs lifting. Any pre_exec hook turns the spawn into a fork, which
        // copies the whole kernel's page tables and stalls its other threads
        // on every `ps` and `git` it starts.
        if !lifts_adjustment(
            &std::fs::read_to_string("/proc/self/oom_score_adj").unwrap_or_default(),
        ) {
            return;
        }
        // Only async-signal-safe syscalls run between fork and exec, so a
        // refusal cannot be logged here. Killability is best effort: the
        // kernel is non-dumpable (PR_SET_DUMPABLE 0), which makes its
        // /proc/self files root-owned, so an ordinary user may not open
        // oom_score_adj for writing. Open read-only first and write only to
        // raise an inherited negative adjustment (which needs privilege the
        // caller then has); never fail the spawn.
        unsafe {
            command.pre_exec(|| {
                let fd = libc::open(
                    c"/proc/self/oom_score_adj".as_ptr(),
                    libc::O_RDONLY | libc::O_CLOEXEC,
                );
                if fd < 0 {
                    return Ok(());
                }
                let mut adjustment = [0_u8; 16];
                let count = loop {
                    let result = libc::read(fd, adjustment.as_mut_ptr().cast(), adjustment.len());
                    if result < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                    {
                        continue;
                    }
                    break result;
                };
                libc::close(fd);
                // A positive adjustment is already killable and an
                // unprivileged child may not lower it.
                if count > 0 && adjustment[0] == b'-' {
                    let fd = libc::open(
                        c"/proc/self/oom_score_adj".as_ptr(),
                        libc::O_WRONLY | libc::O_CLOEXEC,
                    );
                    if fd >= 0 {
                        libc::write(fd, b"0\n".as_ptr().cast(), 2);
                        libc::close(fd);
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// Whether a child of a process with this `oom_score_adj` must lift the inherited immunity.
#[cfg(target_os = "linux")]
fn lifts_adjustment(own: &str) -> bool {
    own.starts_with('-')
}

/// Starts `command` inside `run`, which the caller keeps at least until this
/// returns: the child joins it before exec.
pub fn spawn_command(mut command: Command, run: &Run) -> io::Result<Child> {
    make_killable(&mut command);
    #[cfg(unix)]
    run.join(&mut command);
    let child = on_owner(
        Start::Spawn,
        move || command.spawn(),
        |mut child| {
            let _ = child.kill();
            let _ = child.bounded_wait();
        },
    )?;
    run.started(child.id());
    Ok(child)
}

/// Refused once the kernel has begun to stop.
pub fn kernel_stopping() -> io::Error {
    io::Error::other(
        "the kernel is stopping, so it starts no provider; retry after it starts again",
    )
}

static CLOSED: AtomicBool = AtomicBool::new(false);

/// The stop's start: every later spawn is refused, one still queued for the
/// owner included. A spawn the owner already runs finishes, into its run,
/// which the stop or its deadline ends.
pub fn close() {
    CLOSED.store(true, Ordering::Release);
}

/// The next program of a hot reload starts with its spawns open.
#[cfg(any(test, feature = "test-support"))]
pub fn reopen() {
    CLOSED.store(false, Ordering::Release);
}

/// What the spawn owner starts. The stop's close refuses every spawn, never
/// the in-place exec of the next kernel program: a hot reload execs it after
/// its stop began, as the stop's last step.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Spawn,
    NextProgram,
}

/// Whether the kernel has begun to stop, for its end or for a hot reload.
pub fn closed() -> bool {
    CLOSED.load(Ordering::Acquire)
}

fn refused(start: Start) -> bool {
    start == Start::Spawn && closed()
}

// Keep shell/native entry policies aligned with the standard pre-exec hook.
#[cfg(target_os = "linux")]
pub const KILLABLE_SHELL_PREFIX: &str = concat!(
    "IFS= read -r chariox_oom_score_adj < /proc/self/oom_score_adj; ",
    "case \"$chariox_oom_score_adj\" in -*) printf '0\\n' > /proc/self/oom_score_adj;; esac;"
);

/// Replaces this program with `command`, keeping the PID, with `inherited`
/// left open, unless `stopped` says otherwise once the owner runs it. On Linux
/// it runs on the spawn owner thread: parent-death signals follow the spawning
/// thread, and only the calling thread survives `exec`. Returns why `exec`
/// failed, or `None` when it was stopped.
#[cfg(unix)]
pub fn exec_in_place(
    mut command: Command,
    inherited: Vec<i32>,
    stopped: fn() -> bool,
) -> Option<io::Error> {
    use std::os::unix::process::CommandExt;
    let result = on_owner(
        Start::NextProgram,
        move || {
            if stopped() {
                return Ok(());
            }
            for fd in &inherited {
                crate::hot_reload::set_close_on_exec(*fd, false);
            }
            let error = command.exec();
            for fd in &inherited {
                crate::hot_reload::set_close_on_exec(*fd, true);
            }
            Err::<(), _>(error)
        },
        |()| {},
    );
    result.err()
}

/// Starts `command` on a terminal inside `run`, which the caller keeps at
/// least until this returns. portable-pty takes no pre-exec hook, so a shell
/// joins the run before it execs the workload; until then the child is in the
/// kernel's own cgroup, and a stop of the run kills that child by its PID first.
pub fn spawn_pty(
    slave: Box<dyn SlavePty + Send>,
    command: CommandBuilder,
    run: &Run,
) -> io::Result<Box<dyn portable_pty::Child + Send + Sync>> {
    #[cfg(target_os = "linux")]
    let command = {
        let mut command = command;
        let argv = std::mem::take(command.get_argv_mut());
        let entry = format!(
            "{KILLABLE_SHELL_PREFIX} printf 0 > \"$1\" || {{ printf '%s\\n' 'The command did not run because its run could not be contained. It is safe to retry.' >&2; exit 125; }}; shift; exec \"$@\""
        );
        *command.get_argv_mut() = ["/bin/sh", "-c", &entry, "chariox-owned-process"]
            .into_iter()
            .map(std::ffi::OsString::from)
            .chain([run.procs_path().into_os_string()])
            .chain(argv)
            .collect();
        command
    };
    let child = on_owner(
        Start::Spawn,
        move || {
            slave.spawn_command(command).map_err(|error| {
                // An erased anyhow root hides a direct IO error's errno.
                error
                    .downcast::<io::Error>()
                    .unwrap_or_else(io::Error::other)
            })
        },
        |mut child| {
            let _ = child.kill();
            let _ = child.bounded_wait();
        },
    )?;
    if let Some(leader) = child.process_id() {
        run.started(leader);
    }
    Ok(child)
}

#[cfg(not(target_os = "linux"))]
fn on_owner<T>(
    start: Start,
    spawn: impl FnOnce() -> io::Result<T> + Send + 'static,
    _cleanup: fn(T),
) -> io::Result<T>
where
    T: Send + 'static,
{
    if refused(start) {
        return Err(kernel_stopping());
    }
    spawn()
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
static QUEUED_FOR_TESTS: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
fn lock_queued_for_tests() -> std::sync::MutexGuard<'static, Option<std::sync::mpsc::Sender<()>>> {
    QUEUED_FOR_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Tells `queued` once the next job waits for the owner, so a test can act while it waits.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub fn notify_next_queued_for_tests(queued: std::sync::mpsc::Sender<()>) {
    *lock_queued_for_tests() = Some(queued);
}

#[cfg(target_os = "linux")]
fn on_owner<T>(
    start: Start,
    spawn: impl FnOnce() -> io::Result<T> + Send + 'static,
    cleanup: fn(T),
) -> io::Result<T>
where
    T: Send + 'static,
{
    use std::sync::{mpsc, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    // Linux parent-death signals follow the spawning THREAD. Tokio blocking
    // workers can retire while their children are active. This owner stays
    // alive for the process lifetime, preserving bwrap --die-with-parent.
    static OWNER: OnceLock<Result<mpsc::SyncSender<Job>, String>> = OnceLock::new();
    let owner = OWNER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel::<Job>(16);
            std::thread::Builder::new()
                .name("chariox-process-spawn-owner".into())
                .spawn(move || {
                    for job in receiver {
                        // A backend panic must not kill this thread: existing
                        // sandboxes depend on its lifetime, and later callers
                        // must still be able to spawn. Unwinding drops the
                        // failed job's reply sender, returning an error to it.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    }
                })
                .map_err(|error| format!("could not start process spawn owner: {error}"))?;
            Ok(sender)
        })
        .as_ref()
        .map_err(|error| io::Error::other(error.clone()))?;
    if refused(start) {
        return Err(kernel_stopping());
    }
    // Rendezvous transfers ownership to the waiting caller, never to an
    // abandoned reply buffer. An unavailable caller leaves cleanup here.
    let (reply, response) = mpsc::sync_channel(0);
    owner
        .send(Box::new(move || {
            // Queued behind a slow spawn, it may come up after the close.
            let spawned = if refused(start) {
                Err(kernel_stopping())
            } else {
                spawn()
            };
            if let Err(mpsc::SendError(Ok(child))) = reply.send(spawned) {
                cleanup(child);
            }
        }))
        .map_err(|_| io::Error::other("process spawn owner disconnected"))?;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(queued) = lock_queued_for_tests().take() {
        let _ = queued.send(());
    }
    response
        .recv()
        .map_err(|_| io::Error::other("process spawn owner lost its response"))?
}
