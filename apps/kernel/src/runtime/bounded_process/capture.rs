//! Short-lived provider utilities own their output pipes and process cleanup.
//! Reads never block, and stdout plus stderr have one fixed memory budget.
use std::io::{self, Read};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::runtime::stall_watchdog::{Watch, STALL_THRESHOLD};

#[cfg(test)]
thread_local! {
    /// Runs once on this thread as its next captured process starts being stopped, so a test can
    /// look at the kernel's view of an operation in the middle of its cleanup.
    pub(super) static WHILE_CLEANING_UP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(unix)]
#[path = "capture/unix.rs"]
mod platform;
#[cfg(windows)]
use crate::io::windows_pipe_process as platform;

pub(crate) const OUTPUT_LIMIT: usize = 1024 * 1024;
const READ_BUDGET: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) enum CaptureError {
    Io(io::Error),
    TimedOut,
    OutputLimit,
}

impl From<io::Error> for CaptureError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(crate) fn capture(mut command: Command, timeout: Duration) -> Result<Output, CaptureError> {
    command.stdin(Stdio::null());
    capture_command_with_limit(&mut command, timeout, OUTPUT_LIMIT)
}

pub(super) fn capture_command(
    command: &mut Command,
    timeout: Duration,
    watch: &Watch,
) -> Result<Output, CaptureError> {
    capture_wall(command, timeout, 64 * 1024 * 1024, Some(watch))
}

/// How long a captured process may live: a fixed wall-clock budget, or for
/// bulk work that reports progress, a stall budget that restarts whenever the
/// sampled position advances.
pub(super) enum Lifetime<'a> {
    Wall(Instant),
    Progress {
        stall: Duration,
        last_progress: Instant,
        seen: Option<u64>,
        position: &'a mut dyn FnMut() -> io::Result<u64>,
    },
}

impl Lifetime<'_> {
    fn expired(&mut self) -> Result<bool, CaptureError> {
        match self {
            Self::Wall(deadline) => Ok(Instant::now() >= *deadline),
            Self::Progress {
                stall,
                last_progress,
                seen,
                position,
            } => {
                let now = position()?;
                if *seen != Some(now) {
                    *seen = Some(now);
                    *last_progress = Instant::now();
                }
                Ok(last_progress.elapsed() >= *stall)
            }
        }
    }
}

pub(super) fn capture_command_with_progress(
    command: &mut Command,
    stall: Duration,
    position: &mut dyn FnMut() -> io::Result<u64>,
    watch: &Watch,
) -> Result<Output, CaptureError> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let process = platform::Process::spawn(command)?;
    capture_process(
        process,
        Lifetime::Progress {
            stall,
            last_progress: Instant::now(),
            seen: None,
            position,
        },
        64 * 1024 * 1024,
        Some(watch),
    )
}

pub(crate) fn capture_command_with_limit(
    command: &mut Command,
    timeout: Duration,
    output_limit: usize,
) -> Result<Output, CaptureError> {
    capture_wall(command, timeout, output_limit, None)
}

fn capture_wall(
    command: &mut Command,
    timeout: Duration,
    output_limit: usize,
    watch: Option<&Watch>,
) -> Result<Output, CaptureError> {
    let deadline = Instant::now() + timeout;
    // General commands may carry a pinned input file. Provider probes select
    // null stdin explicitly in capture(), rather than replacing caller input.
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let process = platform::Process::spawn(command)?;
    capture_process(process, Lifetime::Wall(deadline), output_limit, watch)
}

pub(super) fn capture_child(mut child: Child, timeout: Duration) -> Result<Output, CaptureError> {
    drop(child.stdin.take());
    if child.stdout.is_none() || child.stderr.is_none() {
        crate::runtime::child_shutdown::stop(&mut child, "capture_missing_pipes")?;
        return Err(
            io::Error::other("child output capture requires piped stdout and stderr").into(),
        );
    }
    let deadline = Instant::now() + timeout;
    capture_process(
        platform::Process::from_child(child)?,
        Lifetime::Wall(deadline),
        64 * 1024 * 1024,
        None,
    )
}

/// The process's own lifetime ended (exit, deadline, stall or shutdown). What is left is
/// cleanup, which the stall threshold judges: the deadline bounded the execution only, so an
/// ordinary timeout being reaped is never taken for a wedged kernel, and a stuck one still is.
fn cleaning_up(watch: Option<&Watch>) {
    if let Some(watch) = watch {
        watch.stage("clean up the process", STALL_THRESHOLD);
    }
}

fn capture_process(
    mut process: platform::Process,
    lifetime: Lifetime<'_>,
    output_limit: usize,
    watch: Option<&Watch>,
) -> Result<Output, CaptureError> {
    let output = run_process(&mut process, lifetime, output_limit, watch);
    // Every way out, including errors, leaves `process` to be stopped and reaped as it drops.
    cleaning_up(watch);
    output
}

fn run_process(
    process: &mut platform::Process,
    mut lifetime: Lifetime<'_>,
    output_limit: usize,
    watch: Option<&Watch>,
) -> Result<Output, CaptureError> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut stdout_closed = false;
    let mut stderr_closed = false;
    loop {
        drain(
            process.child.stdout.as_mut().expect("captured stdout"),
            &mut stdout,
            stderr.len(),
            output_limit,
            &mut stdout_closed,
        )?;
        drain(
            process.child.stderr.as_mut().expect("captured stderr"),
            &mut stderr,
            stdout.len(),
            output_limit,
            &mut stderr_closed,
        )?;
        if let Some(status) = process.child.try_wait()? {
            cleaning_up(watch);
            while drain(
                process.child.stdout.as_mut().expect("captured stdout"),
                &mut stdout,
                stderr.len(),
                output_limit,
                &mut stdout_closed,
            )? {}
            while drain(
                process.child.stderr.as_mut().expect("captured stderr"),
                &mut stderr,
                stdout.len(),
                output_limit,
                &mut stderr_closed,
            )? {}
            if stdout_closed && stderr_closed {
                // No inherited writer exists. Normal commands such as ps must
                // not scan every host descriptor after every successful exit.
                process.finish_closed_output()?;
            } else {
                process.stop()?;
                while drain(
                    process.child.stdout.as_mut().expect("captured stdout"),
                    &mut stdout,
                    stderr.len(),
                    output_limit,
                    &mut stdout_closed,
                )? {}
                while drain(
                    process.child.stderr.as_mut().expect("captured stderr"),
                    &mut stderr,
                    stdout.len(),
                    output_limit,
                    &mut stderr_closed,
                )? {}
            }
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }
        if crate::shutdown::cancelled() {
            // Dropping `process` stops the child and its pipe owners.
            return Err(
                io::Error::new(io::ErrorKind::Interrupted, "the kernel is stopping").into(),
            );
        }
        if lifetime.expired()? {
            return Err(CaptureError::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

// Return true only when this iteration used its read budget. Flooding either
// stream cannot starve the other stream or the process deadline.
fn drain<P: Read + platform::Pipe>(
    pipe: &mut P,
    bytes: &mut Vec<u8>,
    other_len: usize,
    output_limit: usize,
    closed: &mut bool,
) -> Result<bool, CaptureError> {
    let mut buffer = [0_u8; 8192];
    let mut read = 0;
    while read < READ_BUDGET {
        let available = platform::available(pipe)?;
        if available == 0 {
            return Ok(false);
        }
        let len = buffer.len().min(available);
        match pipe.read(&mut buffer[..len]) {
            Ok(0) => {
                *closed = true;
                return Ok(false);
            }
            Ok(len) => {
                if bytes.len() + other_len + len > output_limit {
                    return Err(CaptureError::OutputLimit);
                }
                bytes.extend_from_slice(&buffer[..len]);
                read += len;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

#[cfg(test)]
#[path = "capture/tests.rs"]
mod tests;
