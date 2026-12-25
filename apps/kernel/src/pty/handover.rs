//! A PTY that outlives one kernel program: its reader can be held at a chunk
//! boundary for a hot reload, and the next program adopts the master and the
//! child it inherited.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// What the next program needs to adopt a running PTY. The master fd stays open
/// across `exec`; the child stays this process's child because the PID is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyHandover {
    pub master_fd: i32,
    pub pid: u32,
    pub process_group: Option<i32>,
    /// The memory domain the child joined, which it keeps.
    pub cgroup: Option<std::path::PathBuf>,
    /// The agent whose tools may leave jobs behind, so the new program hands them on the same way.
    pub agent: Option<super::PtyAgent>,
    /// Who launched the commands the child runs, so none of them changes owner.
    pub(crate) submissions: crate::runtime::process_resources::Submissions,
}

/// A running PTY on its way to the next program. The handover names `master`,
/// a copy of the master this program owns until `exec`: whoever owns the PTY
/// here may close its own descriptor while the kernel stops.
#[cfg(unix)]
pub(crate) struct OutgoingPty {
    pub(crate) handover: PtyHandover,
    pub(crate) master: std::os::fd::OwnedFd,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Gate {
    #[default]
    Open,
    HoldRequested,
    Held,
    Stopped,
    Finished,
}

/// Lets a hot reload stop a PTY reader between two reads, so no byte is read
/// into memory that the next program would not receive.
#[derive(Debug)]
pub(crate) struct ReaderGate {
    state: Mutex<Gate>,
    changed: Condvar,
    /// Written to when a hold or stop is requested so a blocked `poll(-1)` on
    /// the PTY master wakes immediately without periodic polling.
    #[cfg(unix)]
    wake: Option<(
        std::os::unix::net::UnixStream,
        std::os::unix::net::UnixStream,
    )>,
}

impl Default for ReaderGate {
    fn default() -> Self {
        #[cfg(unix)]
        let wake = std::os::unix::net::UnixStream::pair()
            .ok()
            .and_then(|(r, w)| {
                r.set_nonblocking(true).ok()?;
                w.set_nonblocking(true).ok()?;
                Some((r, w))
            });
        Self {
            state: Mutex::new(Gate::default()),
            changed: Condvar::new(),
            #[cfg(unix)]
            wake,
        }
    }
}

impl ReaderGate {
    fn lock(&self) -> std::sync::MutexGuard<'_, Gate> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Reader side, between reads: wait here while a hot reload holds the output.
    /// Returns `false` once the owner stopped the reader.
    pub(crate) fn checkpoint(&self) -> bool {
        let mut state = self.lock();
        if *state == Gate::HoldRequested {
            *state = Gate::Held;
            self.changed.notify_all();
        }
        while *state == Gate::Held {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *state != Gate::Stopped
    }

    pub(crate) fn stop(&self) {
        let mut state = self.lock();
        if *state != Gate::Finished {
            *state = Gate::Stopped;
        }
        self.changed.notify_all();
        drop(state);
        self.signal_wake();
    }

    pub(crate) fn finish(&self) {
        *self.lock() = Gate::Finished;
        self.changed.notify_all();
    }

    /// True once the reader is held (or has ended) within `timeout`.
    pub(crate) fn hold(&self, timeout: Duration) -> bool {
        self.request_hold();
        self.wait_held(timeout)
    }

    /// Register before waking a reader, so its next checkpoint sees the hold.
    pub(crate) fn request_hold(&self) {
        let mut state = self.lock();
        if *state == Gate::Open {
            *state = Gate::HoldRequested;
        }
        drop(state);
        self.signal_wake();
    }

    #[cfg(unix)]
    pub(crate) fn wake_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        self.wake.as_ref().map(|(read, _)| read.as_raw_fd())
    }

    #[cfg(unix)]
    pub(crate) fn drain_wake(&self) {
        use std::io::Read;
        let Some((mut read, _)) = self.wake.as_ref().map(|(r, w)| (r, w)) else {
            return;
        };
        let mut buf = [0_u8; 64];
        loop {
            match read.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    fn signal_wake(&self) {
        #[cfg(unix)]
        if let Some((_, mut write)) = self.wake.as_ref().map(|(r, w)| (r, w)) {
            use std::io::Write;
            let _ = write.write(&[1]);
        }
    }

    /// Wait for acknowledgment of an already registered hold.
    pub(crate) fn wait_held(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while *state == Gate::HoldRequested {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        matches!(*state, Gate::Held | Gate::Finished)
    }

    pub(crate) fn release(&self) {
        let mut state = self.lock();
        if matches!(*state, Gate::HoldRequested | Gate::Held) {
            *state = Gate::Open;
        }
        self.changed.notify_all();
    }
}

#[cfg(unix)]
pub(super) use adopted::{AdoptedChild, AdoptedMaster};

#[cfg(unix)]
mod adopted {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    use portable_pty::{Child, ChildKiller, ExitStatus, MasterPty, PtySize};

    /// The master end of a PTY inherited from the previous kernel program.
    pub(in crate::pty) struct AdoptedMaster {
        fd: OwnedFd,
    }

    impl AdoptedMaster {
        /// # Safety
        /// `fd` must be an open PTY master that nothing else owns.
        pub(in crate::pty) unsafe fn from_raw(fd: i32) -> Self {
            Self {
                fd: unsafe { OwnedFd::from_raw_fd(fd) },
            }
        }

        fn file(&self) -> Result<std::fs::File, anyhow::Error> {
            Ok(self.fd.try_clone()?.into())
        }
    }

    impl MasterPty for AdoptedMaster {
        fn resize(&self, size: PtySize) -> Result<(), anyhow::Error> {
            let size = libc::winsize {
                ws_row: size.rows,
                ws_col: size.cols,
                ws_xpixel: size.pixel_width,
                ws_ypixel: size.pixel_height,
            };
            if unsafe { libc::ioctl(self.fd.as_raw_fd(), libc::TIOCSWINSZ, &size) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(())
        }

        fn get_size(&self) -> Result<PtySize, anyhow::Error> {
            let mut size: libc::winsize = unsafe { std::mem::zeroed() };
            if unsafe { libc::ioctl(self.fd.as_raw_fd(), libc::TIOCGWINSZ, &mut size) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(PtySize {
                rows: size.ws_row,
                cols: size.ws_col,
                pixel_width: size.ws_xpixel,
                pixel_height: size.ws_ypixel,
            })
        }

        fn try_clone_reader(&self) -> Result<Box<dyn std::io::Read + Send>, anyhow::Error> {
            Ok(Box::new(self.file()?))
        }

        fn take_writer(&self) -> Result<Box<dyn std::io::Write + Send>, anyhow::Error> {
            Ok(Box::new(self.file()?))
        }

        fn process_group_leader(&self) -> Option<libc::pid_t> {
            match unsafe { libc::tcgetpgrp(self.fd.as_raw_fd()) } {
                pid if pid > 0 => Some(pid),
                _ => None,
            }
        }

        fn as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
            Some(self.fd.as_raw_fd())
        }
    }

    /// A PTY child started by the previous kernel program: still this
    /// process's child, so it is waited for and signalled by PID.
    #[derive(Debug)]
    pub(in crate::pty) struct AdoptedChild {
        pid: u32,
        status: Option<ExitStatus>,
    }

    impl AdoptedChild {
        pub(in crate::pty) fn new(pid: u32) -> Self {
            Self { pid, status: None }
        }

        fn reap(&mut self, options: libc::c_int) -> std::io::Result<Option<ExitStatus>> {
            if let Some(status) = &self.status {
                return Ok(Some(status.clone()));
            }
            let mut raw = 0;
            let reaped = unsafe { libc::waitpid(self.pid as libc::pid_t, &mut raw, options) };
            if reaped < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if reaped == 0 {
                return Ok(None);
            }
            let status = if libc::WIFSIGNALED(raw) {
                let signal = libc::WTERMSIG(raw);
                ExitStatus::with_signal(&signal.to_string())
            } else {
                ExitStatus::with_exit_code(libc::WEXITSTATUS(raw) as u32)
            };
            self.status = Some(status.clone());
            Ok(Some(status))
        }
    }

    impl ChildKiller for AdoptedChild {
        fn kill(&mut self) -> std::io::Result<()> {
            if self.status.is_some() {
                return Ok(());
            }
            if unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGKILL) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
            Box::new(AdoptedChild::new(self.pid))
        }
    }

    impl Child for AdoptedChild {
        fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
            self.reap(libc::WNOHANG)
        }

        fn wait(&mut self) -> std::io::Result<ExitStatus> {
            loop {
                match self.reap(0) {
                    Ok(Some(status)) => return Ok(status),
                    Ok(None) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
        }

        fn process_id(&self) -> Option<u32> {
            Some(self.pid)
        }
    }
}

#[cfg(test)]
mod reader_gate_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn registered_hold_is_acknowledged_and_release_resumes_the_reader() {
        let gate = Arc::new(ReaderGate::default());
        gate.request_hold();
        let reader_gate = Arc::clone(&gate);
        let (resumed, received) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            assert!(reader_gate.checkpoint());
            resumed.send(()).unwrap();
        });
        assert!(gate.wait_held(Duration::from_secs(2)));
        assert!(received.try_recv().is_err());
        gate.release();
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn unacknowledged_or_cancelled_hold_is_not_reported_as_held() {
        let gate = ReaderGate::default();
        assert!(!gate.wait_held(Duration::ZERO));
        assert!(!gate.hold(Duration::ZERO));
        gate.release();
        assert!(!gate.wait_held(Duration::ZERO));
        gate.finish();
        assert!(gate.hold(Duration::ZERO));
    }

    #[cfg(unix)]
    #[test]
    fn row_2374_reader_gate_wakes_poll_immediately_on_hold_and_stop() {
        let gate = Arc::new(ReaderGate::default());
        let wake_fd = gate.wake_fd().expect("unix ReaderGate has wake fd");
        let wait_once = |fd: std::os::fd::RawFd| {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 2_000) };
            (ready, pfd.revents)
        };
        let gate_thread = Arc::clone(&gate);
        let handle = std::thread::spawn(move || {
            let (ready, revents) = wait_once(wake_fd);
            assert_eq!(ready, 1);
            assert_ne!(revents & libc::POLLIN, 0);
            gate_thread.drain_wake();
            assert!(gate_thread.checkpoint());
        });
        std::thread::sleep(Duration::from_millis(15));
        let started = Instant::now();
        assert!(gate.hold(Duration::from_secs(1)));
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "ReaderGate hold must wake blocked poll(-1) immediately without 100ms timeout (elapsed={elapsed:?})"
        );
        gate.release();
        handle.join().unwrap();

        let gate_stop = Arc::clone(&gate);
        let handle = std::thread::spawn(move || {
            let (ready, revents) = wait_once(wake_fd);
            assert_eq!(ready, 1);
            assert_ne!(revents & libc::POLLIN, 0);
            gate_stop.drain_wake();
            assert!(!gate_stop.checkpoint());
        });
        std::thread::sleep(Duration::from_millis(15));
        let started = Instant::now();
        gate.stop();
        handle.join().unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "ReaderGate stop must wake blocked poll(-1) immediately"
        );
    }
}
