//! The end of a command's output once its run has ended. The run's processes
//! are gone or killed and its leader is reaped, so nothing of the run writes
//! any more: what it wrote is in the pipe. Its killed members close their
//! ends as they exit; a process outside the run (one that left the run's
//! group or cgroup, or one the pipe was handed to) may hold it open for ever.
//! So the pipe is read to EOF for at most `EXITING_WRITERS_GRACE`, then read
//! to empty, and whoever still held it is named in the command's output.
use std::io;
use std::time::Duration;

use super::{ExecStream, Record};

/// How long a pipe may stay open after its run ended before its reader stops
/// waiting for EOF. The run's members were killed with it, and closing their
/// ends as they exit takes moments; whether the pipe is held by them or by a
/// process outside the run cannot be told for sure (the holder search misses
/// processes it may not inspect), so it never decides whether to wait. This
/// is the one bounded wait on a command's end.
pub(super) const EXITING_WRITERS_GRACE: Duration = Duration::from_secs(2);

/// What every output pipe of a command is: on Unix its descriptor is read
/// directly once the run has ended.
#[cfg(unix)]
pub(super) use std::os::fd::AsFd as Pipe;
#[cfg(not(unix))]
pub(super) trait Pipe {}
#[cfg(not(unix))]
impl<T> Pipe for T {}

/// A process other than this kernel that could still write to a pipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Writer {
    pub(super) pid: u32,
    /// Still in the group the run's leader led: one that left the run's
    /// cgroup, or one still exiting when it was looked for.
    pub(super) in_run_group: bool,
}

/// How a pipe ended after its run.
#[derive(Debug)]
pub(super) enum Settled {
    Eof,
    /// Still open after the grace, in these processes; none when the search
    /// found none, failed, or had not finished (unknown).
    Held(Option<Vec<Writer>>),
}

/// A pipe whose run ended before its EOF came: read on until `until`.
pub(super) struct Ending {
    pub(super) until: tokio::time::Instant,
    search: Search,
}

/// Reads what the ended run left in `pipe`. None: it reached EOF. Otherwise
/// the reader reads on until the ending's `until`, and the search for the
/// pipe's holders starts beside it. `run_group` is the group the run's
/// leader led.
pub(super) fn begin(
    pipe: &impl Pipe,
    record: &Record,
    stream: ExecStream,
    run_group: Option<u32>,
) -> io::Result<Option<Ending>> {
    if drain(pipe, record, stream)? {
        return Ok(None);
    }
    Ok(Some(Ending {
        until: tokio::time::Instant::now() + EXITING_WRITERS_GRACE,
        search: Search::start(pipe, run_group),
    }))
}

impl Ending {
    /// The grace has passed: what the pipe holds is read, and it ends there.
    pub(super) fn finish(
        self,
        pipe: &impl Pipe,
        record: &Record,
        stream: ExecStream,
    ) -> io::Result<Settled> {
        if drain(pipe, record, stream)? {
            return Ok(Settled::Eof);
        }
        Ok(Settled::Held(self.search.found()))
    }
}

/// The search for a pipe's writers. It only names them, off the command's
/// completion path: one that fails to start (no descriptor left), fails, or
/// has not finished when the grace ends leaves the holders unknown, never the
/// command's outcome. A search still queued (the blocking pool busy) when the
/// output ends is cancelled and its copy of the pipe closed, so no copy keeps
/// the pipe readable after its output ended.
struct Search {
    found: Option<tokio::sync::oneshot::Receiver<io::Result<Vec<Writer>>>>,
    /// The search's copy of the pipe until the search starts and takes it.
    #[cfg(unix)]
    queued: std::sync::Arc<std::sync::Mutex<Option<std::os::fd::OwnedFd>>>,
}

impl Search {
    #[cfg(unix)]
    fn start(pipe: &impl Pipe, run_group: Option<u32>) -> Self {
        let Ok(owned) = pipe.as_fd().try_clone_to_owned() else {
            return Self {
                found: None,
                queued: Default::default(),
            };
        };
        let queued = std::sync::Arc::new(std::sync::Mutex::new(Some(owned)));
        let (found, receiver) = tokio::sync::oneshot::channel();
        let pipe = queued.clone();
        tokio::task::spawn_blocking(move || {
            let pipe = pipe
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(pipe) = pipe {
                let _ = found.send(super::pipe_holders::writers(&pipe, run_group));
            }
        });
        Self {
            found: Some(receiver),
            queued,
        }
    }

    #[cfg(not(unix))]
    fn start(_pipe: &impl Pipe, _run_group: Option<u32>) -> Self {
        Self { found: None }
    }

    fn found(mut self) -> Option<Vec<Writer>> {
        self.found
            .take()
            .and_then(|mut receiver| receiver.try_recv().ok())
            .and_then(Result::ok)
            .filter(|writers| !writers.is_empty())
    }
}

#[cfg(unix)]
impl Drop for Search {
    fn drop(&mut self) {
        self.queued
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

#[cfg(not(unix))]
fn drain(_pipe: &impl Pipe, _record: &Record, _stream: ExecStream) -> io::Result<bool> {
    Ok(false)
}

/// Reads what `pipe` holds now and then once more; whether it reached EOF.
/// What the ended run wrote is all in the pipe already, so a holder outside
/// the run that keeps writing cannot keep this read going. The pipe is
/// non-blocking (tokio's child pipes and pipe receivers are).
#[cfg(unix)]
fn drain(pipe: &impl Pipe, record: &Record, stream: ExecStream) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let fd = pipe.as_fd().as_raw_fd();
    let mut available: libc::c_int = 0;
    // SAFETY: FIONREAD writes one c_int through a valid pointer.
    if unsafe { libc::ioctl(fd, libc::FIONREAD, &mut available) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut left = usize::try_from(available).unwrap_or(0);
    let mut bytes = vec![0u8; super::buffer::PIPE_READ_BYTES];
    loop {
        let want = match left {
            0 => bytes.len(),
            left => left.min(bytes.len()),
        };
        // SAFETY: reads at most `want <= bytes.len()` into a buffer this function owns.
        let read = unsafe { libc::read(fd, bytes.as_mut_ptr().cast(), want) };
        match usize::try_from(read) {
            Ok(0) => return Ok(true),
            Ok(length) => {
                record
                    .output
                    .lock()
                    .expect("exec output poisoned")
                    .push(stream, &bytes[..length]);
                record.changed.notify_waiters();
                if left == 0 {
                    return Ok(false);
                }
                left = left.saturating_sub(length);
            }
            Err(_) => {
                let failure = io::Error::last_os_error();
                match failure.kind() {
                    io::ErrorKind::WouldBlock => return Ok(false),
                    io::ErrorKind::Interrupted => {}
                    _ => return Err(failure),
                }
            }
        }
    }
}

/// Names, in the command's stderr, the processes that still held its output
/// open when its reader stopped: nothing they write later is captured.
pub(super) fn report(record: &Record, ends: &[Settled]) {
    let mut holders = Vec::new();
    let mut held = false;
    for end in ends {
        if let Settled::Held(writers) = end {
            held = true;
            holders.extend(writers.iter().flatten().copied());
        }
    }
    if !held {
        return;
    }
    holders.sort_unstable();
    holders.dedup();
    let by = if holders.is_empty() {
        "a process this kernel cannot see (unknown)".to_string()
    } else {
        let named = |in_run_group: bool, place: &str| {
            let pids: Vec<String> = holders
                .iter()
                .filter(|writer| writer.in_run_group == in_run_group)
                .map(|writer| writer.pid.to_string())
                .collect();
            (!pids.is_empty()).then(|| format!("pid {} ({place})", pids.join(", ")))
        };
        [
            named(false, "outside the run"),
            named(true, "in the run's process group"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" and ")
    };
    let line = format!(
        "\nthe command's run ended, but its output is still held open by {by}; later output is not captured\n"
    );
    record
        .output
        .lock()
        .expect("exec output poisoned")
        .push(ExecStream::Stderr, line.as_bytes());
    record.changed.notify_waiters();
}
