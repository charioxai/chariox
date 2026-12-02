//! The end of a command's output once its run has ended. The run's processes
//! are gone and its leader is reaped, so nothing of the run writes any more:
//! what it wrote is in the pipe. A process outside the run (one that left the
//! run's group, or one the pipe was handed to) may still hold the pipe open,
//! and its EOF may never come. So the pipe is read to empty without waiting,
//! and whoever still holds it is named in the command's output.
use std::io;

use super::{ExecStream, Record};

/// What every output pipe of a command is: on Unix its descriptor is read
/// directly once the run has ended.
#[cfg(unix)]
pub(super) use std::os::fd::AsFd as Pipe;
#[cfg(not(unix))]
pub(super) trait Pipe {}
#[cfg(not(unix))]
impl<T> Pipe for T {}

/// How a pipe ended after its run.
#[derive(Debug)]
pub(super) enum Settled {
    Eof,
    /// Still open in these processes outside the run; empty when none could
    /// be found (another user's process, or no way to look).
    Held(Vec<u32>),
}

/// Reads what the ended run left in `pipe`. None: only members of the run's
/// group, killed with it and still exiting, hold it, so its EOF follows.
/// `run_group` is the group the run's leader led.
#[cfg(unix)]
pub(super) async fn settle(
    pipe: &impl Pipe,
    record: &Record,
    stream: ExecStream,
    run_group: Option<u32>,
) -> io::Result<Option<Settled>> {
    if drain(pipe.as_fd(), record, stream)? {
        return Ok(Some(Settled::Eof));
    }
    let owned = pipe.as_fd().try_clone_to_owned()?;
    let writers =
        tokio::task::spawn_blocking(move || super::pipe_holders::writers(&owned, run_group))
            .await
            .map_err(io::Error::other)?;
    // The last writer may have closed while they were looked for.
    if drain(pipe.as_fd(), record, stream)? {
        return Ok(Some(Settled::Eof));
    }
    Ok(match writers {
        Ok(writers) if writers.outside.is_empty() && writers.in_run => None,
        Ok(writers) => Some(Settled::Held(writers.outside)),
        Err(_) => Some(Settled::Held(Vec::new())),
    })
}

#[cfg(not(unix))]
pub(super) async fn settle(
    _pipe: &impl Pipe,
    _record: &Record,
    _stream: ExecStream,
    _run_group: Option<u32>,
) -> io::Result<Option<Settled>> {
    Ok(None)
}

/// Reads what `pipe` holds now and then once more; whether it reached EOF.
/// What the ended run wrote is all in the pipe already, so a holder outside
/// the run that keeps writing cannot keep this read going. The pipe is
/// non-blocking (tokio's child pipes and pipe receivers are).
#[cfg(unix)]
fn drain(
    pipe: std::os::fd::BorrowedFd<'_>,
    record: &Record,
    stream: ExecStream,
) -> io::Result<bool> {
    use std::os::fd::AsRawFd;
    let fd = pipe.as_raw_fd();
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

/// Names, in the command's stderr, the processes outside its run that still
/// hold its output open: nothing they write later is captured.
pub(super) fn report(record: &Record, ends: &[Settled]) {
    let mut holders = Vec::new();
    let mut held = false;
    for end in ends {
        if let Settled::Held(pids) = end {
            held = true;
            holders.extend(pids);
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
        let pids: Vec<String> = holders.iter().map(u32::to_string).collect();
        format!("pid {} (outside the run, still running)", pids.join(", "))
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
