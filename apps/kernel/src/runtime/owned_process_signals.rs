//! A process this kernel did not start (a dead kernel's provider) is signalled
//! only through a handle pinned to its witnessed birth. What this kernel starts
//! is contained by its run (`runtime::containment`).
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::io;

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct ProcessIdentity {
    pid: u32,
    parent: u32,
    start: String,
    exited: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProcessWitness {
    root: u32,
    exclusive_session: Option<u32>,
    owned: BTreeMap<u32, String>,
    marker: Option<Vec<u8>>,
}

impl ProcessWitness {
    /// A Room job leading the session it was launched in, as the record a hot
    /// reload hands over names it; its processes are in its run.
    pub(crate) fn launched(pid: u32) -> Self {
        #[cfg(target_os = "linux")]
        let start = linux_start(pid).ok().flatten().unwrap_or_default();
        #[cfg(not(target_os = "linux"))]
        let start = String::new();
        Self {
            root: pid,
            exclusive_session: Some(pid),
            owned: BTreeMap::from([(pid, start)]),
            marker: None,
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.root
    }
}

#[cfg(target_os = "linux")]
fn pin_birth(pid: u32, start: &str) -> io::Result<Option<std::os::fd::OwnedFd>> {
    use std::os::fd::FromRawFd;
    if pid <= 1 || pid > i32::MAX as u32 || start.is_empty() {
        return Err(io::Error::other("invalid process birth witness"));
    }
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let handle = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) };
    // Match the birth after opening. The verified handle keeps this target
    // stable if it exits and its numeric PID is reused before signal delivery.
    if witnessed_exit(start, witnessed_row(pid)?)? {
        return Ok(None);
    }
    Ok(Some(handle))
}

#[cfg(target_os = "linux")]
fn send_handle_signal(fd: std::os::fd::RawFd, signal: i32) -> io::Result<()> {
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd,
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if result >= 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(error)
    }
}

#[cfg(target_os = "linux")]
fn linux_row(pid: u32, stat: io::Result<Vec<u8>>) -> io::Result<Option<ProcessIdentity>> {
    let bytes = match stat {
        Ok(bytes) => bytes,
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
            return Ok(None)
        }
        // hidepid or another user's process: its group and session stay
        // visible, its start identity does not, so it is never ours.
        Err(error) if matches!(error.raw_os_error(), Some(libc::EACCES | libc::EPERM)) => {
            return Ok(unreadable_row(pid))
        }
        Err(error) => return Err(error),
    };
    // The process name is arbitrary bytes; the numbers follow its last ')'.
    let Some(end) = bytes.iter().rposition(|byte| *byte == b')') else {
        return Err(io::Error::other("invalid process identity"));
    };
    let tail = std::str::from_utf8(&bytes[end + 1..]).map_err(io::Error::other)?;
    let fields: Vec<_> = tail.split_whitespace().collect();
    if fields.len() < 20 {
        return Err(io::Error::other("short process identity"));
    }
    // A row whose ids are not numbers (a process that is exiting, or one in another PID
    // namespace) is not one of ours, like a row that has vanished: it must not fail the
    // snapshot of every process on the host.
    let (Ok(parent), Ok(_group), Ok(_session)) = (
        fields[1].parse(),
        fields[2].parse::<u32>(),
        fields[3].parse::<u32>(),
    ) else {
        return Ok(None);
    };
    Ok(Some(ProcessIdentity {
        pid,
        parent,
        start: fields[19].into(),
        exited: matches!(fields[0], "Z" | "X"),
    }))
}

#[cfg(target_os = "linux")]
fn witnessed_row(pid: u32) -> io::Result<Option<ProcessIdentity>> {
    match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(bytes) => linux_row(pid, Ok(bytes)),
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_start(pid: u32) -> io::Result<Option<String>> {
    let Some(row) = witnessed_row(pid)? else {
        return Ok(None);
    };
    if row.start.is_empty() {
        return Err(io::Error::other("process start identity unavailable"));
    }
    Ok((!row.exited).then_some(row.start))
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_ancestors() -> io::Result<std::collections::BTreeSet<u32>> {
    let mut ancestors = std::collections::BTreeSet::new();
    let mut pid = std::process::id();
    while pid > 1 && ancestors.insert(pid) {
        let Some(row) = witnessed_row(pid)? else {
            break;
        };
        pid = row.parent;
    }
    Ok(ancestors)
}

/// A stopped process pinned to its recorded birth. Each orphan must carry its
/// own launch witness, because a descendant can belong to another kernel.
#[cfg(target_os = "linux")]
pub(crate) struct FrozenLinuxProcess {
    pid: u32,
    start: String,
    handle: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl FrozenLinuxProcess {
    pub(crate) fn stop(pid: u32, start: &str) -> io::Result<Option<Self>> {
        use std::os::fd::AsRawFd as _;
        let Some(row) = witnessed_row(pid)? else {
            return Ok(None);
        };
        if row.start != start || row.exited {
            return Ok(None);
        }
        let Some(handle) = pin_birth(row.pid, &row.start)? else {
            return Ok(None);
        };
        send_handle_signal(handle.as_raw_fd(), libc::SIGSTOP)?;
        Ok(Some(Self {
            pid,
            start: start.to_owned(),
            handle,
        }))
    }

    pub(crate) fn is_quiescent(&self, namespace: &std::path::Path) -> io::Result<bool> {
        if witnessed_exit(&self.start, witnessed_row(self.pid)?)? {
            return Ok(true);
        }
        let root = std::path::PathBuf::from(format!("/proc/{}", self.pid));
        let result = (|| {
            if std::fs::read_link(root.join("ns/pid"))? != namespace {
                return Err(io::Error::other("stopped process changed PID namespace"));
            }
            for task in std::fs::read_dir(root.join("task"))? {
                let stat = match std::fs::read(task?.path().join("stat")) {
                    Ok(stat) => stat,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                let state = stat
                    .iter()
                    .rposition(|byte| *byte == b')')
                    .and_then(|end| stat.get(end + 2));
                if !matches!(state, Some(b'T' | b't' | b'Z' | b'X')) {
                    return Ok(false);
                }
            }
            Ok(true)
        })();
        // A process can exit while the namespace and threads are being read.
        if witnessed_exit(&self.start, witnessed_row(self.pid)?)? {
            return Ok(true);
        }
        result
    }

    pub(crate) fn kill(self) -> io::Result<()> {
        use std::os::fd::AsRawFd as _;
        let fd = self.handle.as_raw_fd();
        send_handle_signal(fd, libc::SIGKILL)?;
        // A pending SIGKILL prevents the stopped task running user code.
        send_handle_signal(fd, libc::SIGCONT)
    }
}

#[cfg(target_os = "linux")]
fn witnessed_exit(start: &str, row: Option<ProcessIdentity>) -> io::Result<bool> {
    match row {
        None => Ok(true),
        Some(row) if row.start.is_empty() => {
            Err(io::Error::other("owned process identity is unreadable"))
        }
        Some(row) => Ok(row.start != start || row.exited),
    }
}

#[cfg(target_os = "linux")]
fn unreadable_row(pid: u32) -> Option<ProcessIdentity> {
    let id = i32::try_from(pid).ok()?;
    let (group, session) = unsafe { (libc::getpgid(id), libc::getsid(id)) };
    (group > 0 && session > 0).then(|| ProcessIdentity {
        pid,
        parent: 0,
        start: String::new(),
        exited: false,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    fn row(pid: u32, parent: u32, start: &str) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            parent,
            start: start.into(),
            exited: false,
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn witnessed_exit_distinguishes_zombies_reuse_and_unknown_identity() {
        assert!(!witnessed_exit("birth", Some(row(42, 1, "birth"))).unwrap());
        let mut zombie = row(42, 1, "birth");
        zombie.exited = true;
        assert!(witnessed_exit("birth", Some(zombie)).unwrap());
        assert!(witnessed_exit("birth", Some(row(42, 1, "new-birth"))).unwrap());
        assert!(witnessed_exit("birth", None).unwrap());
        assert!(witnessed_exit("birth", Some(row(42, 1, ""))).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_row_with_non_numeric_ids_is_skipped_not_an_error() {
        let stat =
            |ids: &str| format!("77 (x) S {ids} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 5000 0").into_bytes();
        assert!(linux_row(77, Ok(stat("1 1 1"))).unwrap().is_some());
        for ids in ["1 -1 1", "1 1 -1", "-1 1 1"] {
            assert!(
                linux_row(77, Ok(stat(ids))).unwrap().is_none(),
                "a row with ids `{ids}` failed the snapshot"
            );
        }
    }
}
