//! OS containment for the Node.js LTS worker child, prepared in the supervisor
//! before `fork()` and applied async-signal-safely in `pre_exec` before
//! `execve(node)` so zero guest JS code ever executes uncontained.
use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
pub mod cgroup;
#[cfg(target_os = "linux")]
mod landlock;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macho;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod seatbelt;

pub const FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const DESCRIPTORS: u64 = 128;

#[derive(Debug, Clone)]
pub struct ContainmentPaths {
    pub node_binary: PathBuf,
    pub release_root: PathBuf,
    pub harness_file: PathBuf,
    /// Only the App installation's private `data` and `tmp` directories.
    pub writable_dirs: Vec<PathBuf>,
}

pub struct PreparedContainment {
    #[cfg(target_os = "linux")]
    inner: linux::PreparedLinux,
    #[cfg(target_os = "macos")]
    inner: macos::PreparedMacos,
}

impl PreparedContainment {
    /// Prepare OS containment descriptors/filters before `fork()`.
    /// Failure is fatal: there is no uncontained execution mode.
    pub fn prepare(paths: &ContainmentPaths) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self {
                inner: linux::prepare(paths)?,
            })
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                inner: macos::prepare(paths)?,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = paths;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Node worker containment requires Linux or macOS",
            ))
        }
    }

    /// Prepare OS containment for the `identity` `--version` probe of `node_binary`,
    /// granting execute/read access only to that candidate and its runtime libraries.
    pub fn prepare_probe(node_binary: &Path) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            Ok(Self {
                inner: linux::prepare_probe(node_binary)?,
            })
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                inner: macos::prepare_probe(node_binary)?,
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = node_binary;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Node worker containment requires Linux or macOS",
            ))
        }
    }

    /// Apply prepared OS containment inside `Command::pre_exec` before `execve(node)`.
    ///
    /// # Safety
    /// Must only be called in the child process between `fork` and `exec`,
    /// where only async-signal-safe syscalls are permitted.
    pub unsafe fn apply_in_child(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            self.inner.apply_in_child()
        }
        #[cfg(target_os = "macos")]
        {
            self.inner.apply_in_child()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Node worker containment requires Linux or macOS",
            ))
        }
    }
}

/// Verify that OS containment primitives are supported on this host before
/// advertising `CXAWR001` readiness to the kernel supervisor.
pub fn verify_available(paths: &ContainmentPaths) -> io::Result<()> {
    let _prepared = PreparedContainment::prepare(paths)?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) struct Rlimits {
    fsize: libc::rlimit,
    nofile: libc::rlimit,
    core: libc::rlimit,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
type RlimitResource = libc::__rlimit_resource_t;
#[cfg(all(
    any(target_os = "linux", target_os = "macos"),
    not(all(target_os = "linux", target_env = "gnu"))
))]
type RlimitResource = libc::c_int;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn prepare_rlimits() -> io::Result<Rlimits> {
    let clamp = |resource: RlimitResource, desired: u64| -> io::Result<libc::rlimit> {
        let mut old = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { libc::getrlimit(resource, &mut old) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let hard = (desired as libc::rlim_t).min(old.rlim_max);
        let soft = hard.min(old.rlim_cur);
        Ok(libc::rlimit {
            rlim_cur: soft,
            rlim_max: hard,
        })
    };
    Ok(Rlimits {
        fsize: clamp(libc::RLIMIT_FSIZE, FILE_BYTES)?,
        nofile: clamp(libc::RLIMIT_NOFILE, DESCRIPTORS)?,
        core: clamp(libc::RLIMIT_CORE, 0)?,
    })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) unsafe fn apply_rlimits(limits: &Rlimits) -> io::Result<()> {
    for (resource, limit) in [
        (libc::RLIMIT_FSIZE, &limits.fsize),
        (libc::RLIMIT_NOFILE, &limits.nofile),
        (libc::RLIMIT_CORE, &limits.core),
    ] {
        if libc::setrlimit(resource, limit) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
