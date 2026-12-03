use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::containment::PreparedWorkspace;
use super::{HarnessError, Result};

const TERM_GRACE_PERIOD: Duration = Duration::from_millis(500);

pub(super) struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Child process forked, contained, and parked inside `pre_exec` right BEFORE `execve`.
pub(super) struct ParkedHarness {
    barrier_w: Option<OwnedFd>,
    spawn_thread: Option<JoinHandle<io::Result<Child>>>,
}

impl ParkedHarness {
    /// Releases the pre-`exec` barrier so the child executes `execve` into the harness binary.
    pub(super) fn release_exec(mut self) -> Result<ManagedHarnessProcess> {
        if let Some(w) = self.barrier_w.take() {
            let _ = write_all_fd(w.as_raw_fd(), b"G");
            drop(w);
        }
        let child = self
            .spawn_thread
            .take()
            .expect("spawn thread present")
            .join()
            .map_err(|_| {
                HarnessError::Io(io::Error::other("harness launcher thread panicked"))
            })??;
        let pid = child.id();
        Ok(ManagedHarnessProcess {
            pid,
            child: Some(child),
        })
    }

    /// Aborts the parked child BEFORE `execve` and waits for the launcher thread to reap it.
    pub(super) fn abort_before_exec(mut self) {
        if let Some(w) = self.barrier_w.take() {
            let _ = write_all_fd(w.as_raw_fd(), b"A");
            drop(w);
        }
        if let Some(handle) = self.spawn_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ParkedHarness {
    fn drop(&mut self) {
        if let Some(w) = self.barrier_w.take() {
            let _ = write_all_fd(w.as_raw_fd(), b"A");
            drop(w);
        }
        if let Some(handle) = self.spawn_thread.take() {
            let _ = handle.join();
        }
    }
}

/// Running harness child process tracked by exact positive PID.
pub(super) struct ManagedHarnessProcess {
    pid: u32,
    child: Option<Child>,
}

impl ManagedHarnessProcess {
    pub(super) fn pid(&self) -> u32 {
        self.pid
    }

    /// Waits for normal completion and collects stdout/stderr.
    pub(super) fn wait_output(&mut self) -> Result<ProcessOutput> {
        let Some(child) = self.child.take() else {
            return Ok(ProcessOutput {
                exit_code: None,
                signal: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        };
        let out = child.wait_with_output()?;
        Ok(ProcessOutput {
            exit_code: out.status.code(),
            signal: out.status.signal(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    /// Sends `SIGTERM` -> grace timeout -> `SIGKILL` to the exact positive child PID
    /// and waits until the child is completely reaped before returning.
    pub(super) fn terminate_and_wait(&mut self) -> Result<ProcessOutput> {
        let Some(mut child) = self.child.take() else {
            return Ok(ProcessOutput {
                exit_code: None,
                signal: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        };
        let pid = child.id() as libc::pid_t;
        if pid > 1 && child.try_wait()?.is_none() {
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
            let deadline = Instant::now() + TERM_GRACE_PERIOD;
            while Instant::now() < deadline {
                if child.try_wait()?.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if child.try_wait()?.is_none() {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        let out = child.wait_with_output()?;
        Ok(ProcessOutput {
            exit_code: out.status.code(),
            signal: out.status.signal(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }
}

/// Forks a contained harness child process and parks it at the kernel-held pre-`exec`
/// barrier pipe BEFORE `execve`. Returns only once the child confirms it has entered
/// containment and is parked at the barrier.
pub(super) fn spawn_parked_at_barrier(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    workspace: &PreparedWorkspace,
) -> Result<ParkedHarness> {
    let (ready_r, ready_w) = create_cloexec_pipe()?;
    let (barrier_r, barrier_w) = create_cloexec_pipe()?;
    let ws_fd = dup_cloexec(workspace.workspace_fd())?;

    #[cfg(target_os = "macos")]
    let mut cmd = {
        let profile = super::containment::build_macos_seatbelt_profile(workspace, program)?;
        let mut c = Command::new(super::containment::SANDBOX_EXEC_PATH);
        c.arg("-p").arg(profile).arg("--").arg(program).args(args);
        c
    };

    #[cfg(target_os = "linux")]
    let linux_plan = super::containment::build_linux_landlock_plan(workspace, program)?;

    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new(program);
        c.args(args);
        c
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let mut cmd = {
        let mut c = Command::new(program);
        c.args(args);
        c
    };

    cmd.env_clear();
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let ready_w_raw = ready_w.as_raw_fd();
    let barrier_r_raw = barrier_r.as_raw_fd();
    let ws_fd_raw = ws_fd.as_raw_fd();

    let spawn_thread = std::thread::spawn(move || -> io::Result<Child> {
        // Keep OwnedFds alive across `cmd.spawn()` so the forked child inherits valid FDs.
        let _keep_ready_w = ready_w;
        let _keep_barrier_r = barrier_r;
        let _keep_ws_fd = ws_fd;

        unsafe {
            cmd.pre_exec(move || {
                // 1. Bind working directory directly to the verified workspace FD.
                if libc::fchdir(ws_fd_raw) != 0 {
                    return Err(io::Error::last_os_error());
                }

                // 2. Apply Linux Landlock inode-bound containment before signalling ready.
                #[cfg(target_os = "linux")]
                super::containment::apply_linux_landlock_in_pre_exec(&linux_plan, ws_fd_raw)?;

                // 3. Signal parent that child is contained and parked right before execve.
                let pid_bytes = libc::getpid().to_ne_bytes();
                write_all_fd(ready_w_raw, &pid_bytes)?;
                libc::close(ready_w_raw);

                // 4. Block at kernel-held pre-exec barrier until parent sends 'G' (go) or 'A' (abort).
                let mut cmd_byte = [0u8; 1];
                let n = read_one_fd(barrier_r_raw, &mut cmd_byte)?;
                libc::close(barrier_r_raw);
                if n == 1 && cmd_byte[0] == b'G' {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(libc::ECANCELED))
                }
            });
        }

        cmd.spawn()
    });

    // Wait for child to confirm containment and arrival at the pre-exec barrier.
    let mut pid_buf = [0u8; 4];
    let got = read_exact_fd(ready_r.as_raw_fd(), &mut pid_buf)?;
    drop(ready_r);
    if got != 4 {
        // Child exited or failed containment before reaching barrier; surface spawn error.
        drop(barrier_w);
        let spawn_res = spawn_thread
            .join()
            .map_err(|_| HarnessError::Io(io::Error::other("harness launcher thread panicked")))?;
        return match spawn_res {
            Err(err) => Err(HarnessError::Io(err)),
            Ok(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(HarnessError::Io(io::Error::other(
                    "harness failed before pre-exec barrier",
                )))
            }
        };
    }

    Ok(ParkedHarness {
        barrier_w: Some(barrier_w),
        spawn_thread: Some(spawn_thread),
    })
}

fn create_cloexec_pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(HarnessError::Io(io::Error::last_os_error()));
    }
    for fd in fds {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::close(fds[0]);
                libc::close(fds[1]);
            }
            return Err(HarnessError::Io(err));
        }
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn dup_cloexec(fd: RawFd) -> Result<OwnedFd> {
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if raw < 0 {
        return Err(HarnessError::Io(io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn write_all_fd(fd: RawFd, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        buf = &buf[n as usize..];
    }
    Ok(())
}

fn read_one_fd(fd: RawFd, buf: &mut [u8; 1]) -> io::Result<usize> {
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), 1) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(n as usize);
    }
}

fn read_exact_fd(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = unsafe { libc::read(fd, buf[total..].as_mut_ptr().cast(), buf.len() - total) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            break;
        }
        total += n as usize;
    }
    Ok(total)
}
