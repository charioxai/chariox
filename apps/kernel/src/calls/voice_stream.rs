//! The OnePlus voice stream owner (`chariox-voice-stream`, run as q6voiced) reopens the
//! VoiceMMode1 PCM pair so the DSP reads the ports a route change just selected.
//!
//! One request is one bounded exchange: connecting, sending and reading the reply share a
//! single deadline, and the request carries that deadline so the owner drops a request the
//! kernel no longer waits for. A full listen queue fails at once instead of blocking.

use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long one reopen may take, from connect to reply.
pub(super) const REOPEN_LIMIT: Duration = Duration::from_secs(3);

/// Asks the owner to reopen both voice paths for the live call. `Ok(true)` only when the owner
/// confirmed both paths open before the deadline.
pub(super) fn reopen(socket: &Path, limit: Duration) -> std::io::Result<bool> {
    let started = Instant::now();
    let deadline_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .saturating_add(limit)
        .as_millis();
    let mut stream = connect_now(socket)?;
    let remaining = || {
        limit
            .checked_sub(started.elapsed())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::TimedOut))
    };
    stream.set_write_timeout(Some(remaining()?))?;
    stream.write_all(format!("reopen {deadline_ms}\n").as_bytes())?;
    stream.set_read_timeout(Some(remaining()?))?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    Ok(reply == *b"1")
}

/// Connects without waiting: a Unix socket whose listen queue is full refuses a non-blocking
/// connect with `EAGAIN`, so a stalled owner can never hold the caller here.
fn connect_now(socket: &Path) -> std::io::Result<UnixStream> {
    let bytes = socket.as_os_str().as_bytes();
    // SAFETY: an all-zero sockaddr_un is a valid empty address.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= address.sun_path.len() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = *byte as libc::c_char;
    }
    // SAFETY: plain socket(2); the result is checked before use.
    #[cfg(target_os = "linux")]
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    // SAFETY: plain socket(2); non-Linux Unix targets set CLOEXEC and NONBLOCK via fcntl below.
    #[cfg(not(target_os = "linux"))]
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a new descriptor this function owns.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: `fd` is a live descriptor owned by `owned`.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len();
    // SAFETY: `address` is a valid sockaddr_un and `length` covers its family and path.
    let connected = unsafe {
        libc::connect(
            fd,
            std::ptr::addr_of!(address).cast::<libc::sockaddr>(),
            length as libc::socklen_t,
        )
    };
    if connected < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let stream = UnixStream::from(owned);
    stream.set_nonblocking(false)?;
    Ok(stream)
}
