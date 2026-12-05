use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod pipe_owners;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod pipe_owners;

pub(super) trait Pipe: AsRawFd {}
impl<T: AsRawFd> Pipe for T {}

pub(super) fn available(_pipe: &impl Pipe) -> io::Result<usize> {
    // O_NONBLOCK makes the read itself the readiness check on Unix.
    Ok(8192)
}

pub(super) struct Process {
    pub(super) child: Child,
    stopped: bool,
    marker: Option<Vec<u8>>,
}

impl Process {
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        command.process_group(0);
        let marker = format!("{:032x}", rand::random::<u128>());
        command.env("CHARIOX_CAPTURE_OWNER", &marker);
        let mut process = Self::from_child(command.spawn()?)?;
        process.marker = Some(format!("CHARIOX_CAPTURE_OWNER={marker}").into_bytes());
        Ok(process)
    }

    pub(super) fn from_child(child: Child) -> io::Result<Self> {
        let process = Self {
            child,
            stopped: false,
            marker: None,
        };
        for fd in process.pipe_fds() {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(process)
    }

    fn pipe_fds(&self) -> [RawFd; 2] {
        [
            self.child
                .stdout
                .as_ref()
                .expect("captured stdout")
                .as_raw_fd(),
            self.child
                .stderr
                .as_ref()
                .expect("captured stderr")
                .as_raw_fd(),
        ]
    }

    pub(super) fn finish_closed_output(&mut self) -> io::Result<()> {
        self.stopped = true;
        Ok(())
    }

    pub(super) fn stop(&mut self) -> io::Result<()> {
        if self.stopped {
            return Ok(());
        }
        #[cfg(test)]
        if let Some(while_cleaning_up) = super::WHILE_CLEANING_UP.with(|hook| hook.take()) {
            while_cleaning_up();
        }
        // Exact pipe ownership still identifies escaped writers after setsid
        // or reparenting. Names and parent PIDs alone cannot establish ownership.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let cleanup = pipe_owners::terminate(&self.pipe_fds(), self.marker.as_deref());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let cleanup = Ok(());
        // Pipe ownership pins escaped writers. Do not signal a numeric process
        // group: an exited launcher may already have lost that group's ownership.
        if self.child.id() <= 1 {
            return Err(io::Error::other("refusing to signal a protected process"));
        }
        let _ = self.child.kill();
        let reaped = crate::runtime::child_shutdown::stop(&mut self.child, "capture_cleanup");
        self.stopped = true;
        cleanup.and(reaped)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            crate::logging::error_with_fields(
                "subprocess",
                "capture cleanup failed",
                serde_json::json!({"operation": "capture_cleanup", "pid": self.child.id(), "error": error.to_string()}),
            );
        }
    }
}
