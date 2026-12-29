//! OS identity is captured at accept or launch, never supplied in a protocol payload.
use std::io;
use std::os::fd::AsRawFd;

mod exit;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub uid: u32,
    pub start: u64,
    pub version: u32,
    pub executable: String,
}

pub type ProcessIdentitySlot = std::sync::Arc<std::sync::Mutex<Option<ProcessIdentity>>>;

/// Why the OS could not identify a local Unix peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerIdentityError {
    /// Same OS user, but Linux `SO_PEERCRED` reported pid 0 because the peer
    /// runs in a separate PID namespace invisible to the kernel. Only Linux reports it.
    SeparatePidNamespace,
    /// Peer belongs to a different OS user than the kernel.
    DifferentUser,
    /// Credentials or `/proc` identity could not be verified.
    Unavailable,
}

fn invalid() -> io::Error {
    io::Error::other("process identity unavailable or changed")
}

/// The one definitive answer to "is this process still there": it exited, or its
/// pid now names another process. Every other failure leaves the question open.
fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "process exited")
}

/// Sorts an OS error into the three answers a caller acts on: `NotFound` (the process
/// is gone), `PermissionDenied` (another user's process) and the rest (transient:
/// out of memory or descriptors, a busy host), which prove nothing about the process.
fn classify(error: io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(libc::ESRCH | libc::ENOENT) => gone(),
        Some(libc::EPERM | libc::EACCES) => io::Error::from(io::ErrorKind::PermissionDenied),
        _ => error,
    }
}

/// What the OS says about a process identity right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Present,
    Gone,
    /// The OS could not answer. A decision that ends authority must not act on it.
    Unconfirmed,
}

impl ProcessIdentity {
    pub fn presence(&self) -> Presence {
        match inspect(self.pid) {
            Ok((current, _)) if current == *self => Presence::Present,
            Ok(_) => Presence::Gone,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Presence::Gone,
            Err(_) => Presence::Unconfirmed,
        }
    }

    /// Confirmed running. Use it to allow something; use `gone` to end something.
    pub fn alive(&self) -> bool {
        self.presence() == Presence::Present
    }

    /// Confirmed exited, or the pid names another process now.
    pub fn gone(&self) -> bool {
        self.presence() == Presence::Gone
    }

    /// The same OS process: an exec keeps the pid, owner and start, and changes the executable.
    pub fn same_process(&self, other: &Self) -> bool {
        self.pid == other.pid && self.uid == other.uid && self.start == other.start
    }

    /// Confirmed exited, or the pid names a process born later. Unlike `gone`, an exec in the
    /// same process is no exit.
    pub fn exited(&self) -> bool {
        match inspect(self.pid) {
            Ok((current, _)) => !self.same_process(&current),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
    }

    /// Only the identity tests ask this: approval binds to the holder, not to where the requester sits now.
    #[cfg(any(test, feature = "test-support"))]
    pub fn contains(&self, peer: &Self) -> bool {
        self.alive() && peer.alive() && ancestry(peer).is_ok_and(|chain| chain.contains(self))
    }

    /// `contains`, except that a check the OS could not answer keeps the answer "yes".
    /// For ending something already admitted (a delivery), never for allowing something.
    pub fn may_contain(&self, peer: &Self) -> bool {
        if self.gone() || peer.gone() {
            return false;
        }
        match ancestry(peer) {
            Ok(chain) => chain.contains(self),
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        }
    }
}

pub fn ancestry(peer: &ProcessIdentity) -> io::Result<Vec<ProcessIdentity>> {
    let mut chain = Vec::new();
    let mut current = peer.clone();
    let mut stopped_parent = None;
    for _ in 0..128 {
        let (checked, parent) = inspect(current.pid)?;
        if checked != current || chain.iter().any(|p: &ProcessIdentity| p.pid == current.pid) {
            return Err(invalid());
        }
        chain.push(current.clone());
        if parent <= 1 || parent == current.pid {
            break;
        }
        match inspect_parent(parent)? {
            Some(next) => current = next,
            None => {
                stopped_parent = Some(parent);
                break;
            }
        }
    }
    // Recheck the whole chain so PID reuse/reparenting during traversal fails closed.
    for pair in chain.windows(2) {
        let (checked, parent) = inspect(pair[0].pid)?;
        if checked != pair[0] || parent != pair[1].pid {
            return Err(invalid());
        }
    }
    if let (Some(last), Some(expected_parent)) = (chain.last(), stopped_parent) {
        let (checked, parent) = inspect(last.pid)?;
        if checked != *last || parent != expected_parent {
            return Err(invalid());
        }
    }
    Ok(chain)
}

/// Whether `ancestor` started `peer`, itself or through other programs. Unlike `ancestry`, this
/// goes on past a process that hides its program from its own user, as another kernel does: the
/// OS still says who started it.
pub fn descends_from(peer: &ProcessIdentity, ancestor: &ProcessIdentity) -> io::Result<bool> {
    let mut links: Vec<(u32, u32, u64)> = Vec::new();
    let mut pid = peer.pid;
    let found = loop {
        let (parent, start) = match parent_and_start(pid) {
            // On macOS another user's process does not say: this user's processes end below it.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && !links.is_empty() => {
                break false;
            }
            link => link?,
        };
        if links.is_empty() && start != peer.start
            || links.len() == 128
            || links.iter().any(|&(known, ..)| known == pid)
        {
            return Err(invalid());
        }
        links.push((pid, parent, start));
        if pid == ancestor.pid {
            break start == ancestor.start;
        }
        if parent <= 1 {
            break false;
        }
        pid = parent;
    };
    // A pid reused or a parent replaced during the walk proves nothing.
    for (pid, parent, start) in links {
        if parent_and_start(pid)? != (parent, start) {
            return Err(invalid());
        }
    }
    Ok(found)
}

#[cfg(target_os = "linux")]
fn parent_and_start(pid: u32) -> io::Result<(u32, u64)> {
    #[cfg(any(test, feature = "test-support"))]
    fault::check(pid)?;
    parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).map_err(classify)?)
}

#[cfg(not(target_os = "linux"))]
fn parent_and_start(pid: u32) -> io::Result<(u32, u64)> {
    inspect(pid).map(|(identity, parent)| (parent, identity.start))
}

#[cfg(not(target_os = "linux"))]
fn inspect_parent(parent: u32) -> io::Result<Option<ProcessIdentity>> {
    match inspect(parent) {
        Ok((identity, _)) => Ok(Some(identity)),
        // A user's kernel can't inspect another user's process (an sshd or login
        // above the user's shell): the chain the kernel's user owns ends there.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(invalid()),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn inspect_parent(parent: u32) -> io::Result<Option<ProcessIdentity>> {
    match inspect_linux(parent) {
        Ok(Inspected::Full(identity, _)) => Ok(Some(identity)),
        // A user's kernel can't inspect another user's process (an sshd or login
        // above the user's shell): the chain the kernel's user owns ends there.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(None),
        // A privilege-separated session daemon (e.g. `sshd-session: user@pts/N`)
        // runs as the user's UID with `PR_SET_DUMPABLE(0)`, so `/proc/{pid}/exe`
        // answers EACCES even though `/proc/{pid}` has our UID. End the chain below
        // it only when no inspectable process of this user sits above it, so a process
        // under the kernel cannot hide the kernel by clearing its dumpable flag.
        Ok(Inspected::UnreadableExe {
            parent: next_parent,
            start,
        }) => unreadable_boundary(parent, next_parent, start).and_then(|boundary| {
            if boundary {
                Ok(None)
            } else {
                Err(invalid())
            }
        }),
        // An absent `/proc/{parent}` must fail closed as unconfirmed rather than
        // truncating the chain or reporting the live peer as gone: under `/proc`
        // `hidepid=2`, same-UID non-dumpable children of the kernel also answer ENOENT.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(invalid()),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn unreadable_boundary(first_pid: u32, first_parent: u32, first_start: u64) -> io::Result<bool> {
    let mut seen = vec![(first_pid, first_start, first_parent)];
    let mut pid = first_parent;
    let mut reached_boundary = false;
    for _ in 0..128 {
        if pid <= 1 {
            reached_boundary = true;
            break;
        }
        if seen.iter().any(|(known, _, _)| *known == pid) {
            return Err(invalid());
        }
        match inspect_linux(pid) {
            Ok(Inspected::Full(identity, _)) => {
                if identity.uid != unsafe { libc::geteuid() } {
                    reached_boundary = true;
                    break;
                }
                return Ok(false);
            }
            Ok(Inspected::UnreadableExe { parent, start }) => {
                seen.push((pid, start, parent));
                pid = parent;
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                reached_boundary = true;
                break;
            }
            // Do not treat ENOENT as an external boundary: under `/proc` `hidepid=2`,
            // same-UID non-dumpable processes also disappear with ENOENT. Map it to
            // `invalid()` so callers report `Unconfirmed` rather than peer-exited.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(invalid()),
            Err(error) => return Err(error),
        }
    }
    if !reached_boundary {
        return Err(invalid());
    }
    // Recheck every non-dumpable link so PID reuse or reparenting during traversal
    // fails closed.
    for &(pid, start, expected_parent) in &seen {
        match inspect_linux(pid) {
            Ok(Inspected::UnreadableExe {
                parent,
                start: current_start,
            }) if current_start == start && parent == expected_parent => {}
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(invalid()),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

/// The processes running now that sit below `root` in the OS process tree, nearest first,
/// by identity. A process the OS can't read, or that exits while it is read, is left out.
pub fn descendants(root: &ProcessIdentity) -> Vec<ProcessIdentity> {
    let mut children: std::collections::HashMap<u32, Vec<ProcessIdentity>> = Default::default();
    for pid in all_pids() {
        if let Ok((process, parent)) = inspect(pid) {
            children.entry(parent).or_default().push(process);
        }
    }
    let mut found = Vec::new();
    let mut queue = std::collections::VecDeque::from([root.pid]);
    while let Some(parent) = queue.pop_front() {
        for child in children.remove(&parent).unwrap_or_default() {
            if child.pid != root.pid && !found.contains(&child) {
                queue.push_back(child.pid);
                found.push(child);
            }
        }
    }
    found
}

/// One entry from scanning the OS process table for `descendants_checked`.
enum ScannedProcess {
    /// Fully identified process attached under `parent`.
    Known {
        identity: ProcessIdentity,
        parent: u32,
    },
    /// Process whose executable or identity was denied, but whose `parent` PID is known so it
    /// keeps its place in the tree.
    Opaque { pid: u32, parent: u32 },
    /// Process exited during the scan (`NotFound` / zombie).
    Gone,
    /// Process could not be placed in the tree (unreadable parent or transient OS error).
    Unplaced,
}

fn collect_checked_descendants(
    root: &ProcessIdentity,
    entries: impl IntoIterator<Item = ScannedProcess>,
) -> Option<Vec<ProcessIdentity>> {
    enum TreeChild {
        Known(ProcessIdentity),
        Opaque,
    }
    let mut children: std::collections::HashMap<u32, Vec<TreeChild>> = Default::default();
    let mut root_seen = false;
    for entry in entries {
        match entry {
            ScannedProcess::Known { identity, parent } => {
                if identity.same_process(root) {
                    root_seen = true;
                }
                children
                    .entry(parent)
                    .or_default()
                    .push(TreeChild::Known(identity));
            }
            ScannedProcess::Opaque { pid, parent } => {
                if pid == root.pid {
                    return None;
                }
                children.entry(parent).or_default().push(TreeChild::Opaque);
            }
            ScannedProcess::Gone => {}
            ScannedProcess::Unplaced => return None,
        }
    }
    if !root_seen {
        return None;
    }
    let mut found = Vec::new();
    let mut queue = std::collections::VecDeque::from([root.pid]);
    while let Some(parent) = queue.pop_front() {
        for child in children.remove(&parent).unwrap_or_default() {
            match child {
                TreeChild::Opaque => return None,
                TreeChild::Known(identity) => {
                    if identity.pid != root.pid && !found.contains(&identity) {
                        queue.push_back(identity.pid);
                        found.push(identity);
                    }
                }
            }
        }
    }
    Some(found)
}

#[cfg(target_os = "linux")]
fn scan_pid_for_tree(pid: u32) -> ScannedProcess {
    let stat = match crate::runtime::proc_file::text(format!("/proc/{pid}/stat")).map_err(classify)
    {
        Ok(stat) => stat,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return ScannedProcess::Gone,
        Err(_) => return ScannedProcess::Unplaced,
    };
    let parent = match parse_stat(&stat) {
        Ok((parent, _)) => parent,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return ScannedProcess::Gone,
        Err(_) => return ScannedProcess::Unplaced,
    };
    match inspect_linux(pid) {
        Ok(Inspected::Full(identity, parent)) => ScannedProcess::Known { identity, parent },
        Ok(Inspected::UnreadableExe { parent, .. }) => ScannedProcess::Opaque { pid, parent },
        Err(error) if error.kind() == io::ErrorKind::NotFound => ScannedProcess::Gone,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            ScannedProcess::Opaque { pid, parent }
        }
        Err(_) => ScannedProcess::Unplaced,
    }
}

#[cfg(target_os = "macos")]
fn scan_pid_for_tree(pid: u32) -> ScannedProcess {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut _,
            std::mem::size_of_val(&info) as i32,
        ) == std::mem::size_of_val(&info) as i32
    };
    if !ok {
        let error = classify(io::Error::last_os_error());
        return if error.kind() == io::ErrorKind::NotFound {
            ScannedProcess::Gone
        } else {
            ScannedProcess::Unplaced
        };
    }
    if info.pbi_status == 5 {
        return ScannedProcess::Gone;
    }
    match inspect(pid) {
        Ok((identity, parent)) => ScannedProcess::Known { identity, parent },
        Err(error) if error.kind() == io::ErrorKind::NotFound => ScannedProcess::Gone,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => ScannedProcess::Opaque {
            pid,
            parent: info.pbi_ppid,
        },
        Err(_) => ScannedProcess::Unplaced,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn scan_pid_for_tree(_pid: u32) -> ScannedProcess {
    ScannedProcess::Unplaced
}

/// Like `descendants`, but returns `None` when the OS process listing is incomplete, a process
/// cannot be placed in the tree, or a denied/unreadable process sits in `root`'s subtree.
/// An unrelated denied process placed outside `root`'s subtree does not fail the scan.
pub fn descendants_checked(root: &ProcessIdentity) -> Option<Vec<ProcessIdentity>> {
    let pids = all_pids_checked()?;
    collect_checked_descendants(root, pids.into_iter().map(scan_pid_for_tree))
}

fn all_pids() -> Vec<u32> {
    all_pids_checked().unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn all_pids_checked() -> Option<Vec<u32>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut pids = Vec::new();
    for entry in entries {
        let entry = entry.ok()?;
        if let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        {
            pids.push(pid);
        }
    }
    (!pids.is_empty()).then_some(pids)
}

#[cfg(target_os = "macos")]
fn all_pids_checked() -> Option<Vec<u32>> {
    let wanted = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if wanted <= 0 {
        return None;
    }
    // Room for processes that start between the two calls.
    let mut pids = vec![0i32; wanted as usize + 64];
    // libproc answers with a count of pids, not bytes.
    let count = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr() as *mut _,
            (pids.len() * std::mem::size_of::<i32>()) as i32,
        )
    };
    if count <= 0 || count as usize >= pids.len() {
        return None;
    }
    pids.truncate(count as usize);
    Some(
        pids.into_iter()
            .filter(|pid| *pid > 0)
            .map(|pid| pid as u32)
            .collect(),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn all_pids_checked() -> Option<Vec<u32>> {
    None
}

/// Why resolving a requested `--holder-pid` against the requester's ancestry failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderLookupError {
    /// Ancestry was confirmed, and `pid` is not the requester or one of its OS ancestors.
    NotAncestor,
    /// The OS process check failed transiently or could not confirm ancestry.
    Unconfirmed,
}

pub fn holder(peer: &ProcessIdentity, pid: u32) -> Result<ProcessIdentity, HolderLookupError> {
    let chain = ancestry(peer).map_err(|_| HolderLookupError::Unconfirmed)?;
    chain
        .into_iter()
        .find(|p| p.pid == pid && p.uid == peer.uid)
        .ok_or(HolderLookupError::NotAncestor)
}

#[cfg(target_os = "linux")]
enum Inspected {
    Full(ProcessIdentity, u32),
    /// Live process of the kernel's user whose `/proc/{pid}/exe` the OS refused with
    /// `EACCES`/`EPERM` (non-dumpable, such as OpenSSH's `sshd-session: user@pts/N`).
    UnreadableExe {
        parent: u32,
        start: u64,
    },
}

#[cfg(target_os = "linux")]
fn parse_stat(stat: &str) -> io::Result<(u32, u64)> {
    let fields: Vec<_> = stat
        .rsplit_once(')')
        .ok_or_else(invalid)?
        .1
        .split_whitespace()
        .collect();
    match fields.first() {
        Some(&"Z" | &"X") => return Err(gone()),
        Some(_) => {}
        None => return Err(invalid()),
    }
    let parent = fields
        .get(1)
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let start = fields
        .get(19)
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    Ok((parent, start))
}

#[cfg(target_os = "linux")]
fn inspect_linux(pid: u32) -> io::Result<Inspected> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(any(test, feature = "test-support"))]
    fault::check(pid)?;
    let path = format!("/proc/{pid}");
    let stat = crate::runtime::proc_file::text(format!("{path}/stat")).map_err(classify)?;
    let (parent, start) = parse_stat(&stat)?;
    let uid = std::fs::metadata(&path).map_err(classify)?.uid();
    let exe_result = {
        #[cfg(any(test, feature = "test-support"))]
        {
            match fault::check_exe(pid) {
                Ok(()) => std::fs::read_link(format!("{path}/exe")),
                Err(error) => Err(error),
            }
        }
        #[cfg(not(any(test, feature = "test-support")))]
        {
            std::fs::read_link(format!("{path}/exe"))
        }
    };
    // A non-dumpable process can have a root-owned /proc directory. On an
    // executable refusal check the process UID itself, so a hidden same-user
    // parent still goes through the full unreadable_boundary checks.
    let executable = match exe_result.map_err(classify) {
        Ok(target) => Ok(Some(target.to_string_lossy().into_owned())),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let status =
                crate::runtime::proc_file::text(format!("{path}/status")).map_err(classify)?;
            let owner = status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|uids| uids.split_whitespace().next())
                .and_then(|uid| uid.parse::<u32>().ok())
                .ok_or_else(invalid)?;
            if owner == unsafe { libc::geteuid() } {
                Ok(None)
            } else {
                Err(error)
            }
        }
        Err(error) => return Err(error),
    };
    // Count the refusal only after confirming the process is still there.
    let after = crate::runtime::proc_file::text(format!("{path}/stat")).map_err(classify)?;
    if parse_stat(&after)?.1 != start {
        return Err(gone());
    }
    Ok(match executable? {
        Some(executable) => Inspected::Full(
            ProcessIdentity {
                pid,
                uid,
                start,
                version: 0,
                executable,
            },
            parent,
        ),
        None => Inspected::UnreadableExe { parent, start },
    })
}

#[cfg(target_os = "linux")]
pub fn inspect(pid: u32) -> io::Result<(ProcessIdentity, u32)> {
    match inspect_linux(pid)? {
        Inspected::Full(identity, parent) => Ok((identity, parent)),
        Inspected::UnreadableExe { .. } => Err(invalid()),
    }
}

#[cfg(target_os = "linux")]
fn classify_linux_peer_credentials(
    credentials: libc::ucred,
    kernel_uid: u32,
) -> Result<u32, PeerIdentityError> {
    if credentials.uid != kernel_uid {
        return Err(PeerIdentityError::DifferentUser);
    }
    if credentials.pid == 0 {
        return Err(PeerIdentityError::SeparatePidNamespace);
    }
    if credentials.pid < 0 {
        return Err(PeerIdentityError::Unavailable);
    }
    Ok(credentials.pid as u32)
}

#[cfg(target_os = "linux")]
pub fn peer(stream: &tokio::net::UnixStream) -> Result<ProcessIdentity, PeerIdentityError> {
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of_val(&credentials) as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut credentials as *mut _ as *mut _,
            &mut len,
        )
    };
    if result != 0 || len as usize != std::mem::size_of_val(&credentials) {
        return Err(PeerIdentityError::Unavailable);
    }
    let pid = classify_linux_peer_credentials(credentials, unsafe { libc::geteuid() })?;
    let identity = inspect(pid).map_err(|_| PeerIdentityError::Unavailable)?.0;
    if identity.uid != credentials.uid {
        return Err(PeerIdentityError::DifferentUser);
    }
    Ok(identity)
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct UniqueInfo {
    uuid: [u8; 16],
    unique: u64,
    parent_unique: u64,
    version: u32,
    parent_version: u32,
    reserved: [u64; 2],
}

#[cfg(target_os = "macos")]
pub fn inspect(pid: u32) -> io::Result<(ProcessIdentity, u32)> {
    #[cfg(any(test, feature = "test-support"))]
    fault::check(pid)?;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let mut unique = UniqueInfo::default();
    let mut path = [0u8; 4096];
    // The libproc calls report failure with errno: ESRCH means the process is gone,
    // EPERM another user's process, anything else says nothing about the process.
    let failed = || classify(io::Error::last_os_error());
    unsafe {
        if libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut _,
            std::mem::size_of_val(&info) as i32,
        ) != std::mem::size_of_val(&info) as i32
        {
            return Err(failed());
        }
        if info.pbi_status == 5 {
            // SZOMB
            return Err(gone());
        }
        if libc::proc_pidinfo(
            pid as i32,
            17,
            0,
            &mut unique as *mut _ as *mut _,
            std::mem::size_of_val(&unique) as i32,
        ) != std::mem::size_of_val(&unique) as i32
        {
            return Err(failed());
        }
        if libc::proc_pidpath(pid as i32, path.as_mut_ptr() as *mut _, path.len() as u32) <= 0 {
            // As on Linux: an exiting process is gone, and only another user's process
            // answers PermissionDenied (libproc reports its path as unavailable with
            // whatever errno the OS version picks).
            let error = failed();
            return Err(if error.kind() == io::ErrorKind::NotFound {
                error
            } else if info.pbi_uid == libc::geteuid() {
                invalid()
            } else {
                io::Error::from(io::ErrorKind::PermissionDenied)
            });
        }
    }
    let executable =
        String::from_utf8_lossy(&path[..path.iter().position(|b| *b == 0).unwrap_or(path.len())])
            .into_owned();
    Ok((
        ProcessIdentity {
            pid,
            uid: info.pbi_uid,
            start: unique.unique,
            version: unique.version,
            executable,
        },
        info.pbi_ppid,
    ))
}

#[cfg(target_os = "macos")]
pub fn peer(stream: &tokio::net::UnixStream) -> Result<ProcessIdentity, PeerIdentityError> {
    let mut uid = 0;
    let mut gid = 0;
    let mut token = [0u32; 8];
    let mut len = std::mem::size_of_val(&token) as libc::socklen_t;
    unsafe {
        if libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) != 0 {
            return Err(PeerIdentityError::Unavailable);
        }
        if uid != libc::geteuid() {
            return Err(PeerIdentityError::DifferentUser);
        }
        if libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            token.as_mut_ptr() as *mut _,
            &mut len,
        ) != 0
            || len as usize != std::mem::size_of_val(&token)
        {
            return Err(PeerIdentityError::Unavailable);
        }
    }
    let identity = inspect(token[5])
        .map_err(|_| PeerIdentityError::Unavailable)?
        .0;
    if identity.uid != uid || token[1] != uid {
        return Err(PeerIdentityError::DifferentUser);
    }
    if identity.version != token[7] {
        return Err(PeerIdentityError::Unavailable);
    }
    Ok(identity)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn inspect(_: u32) -> io::Result<(ProcessIdentity, u32)> {
    Err(invalid())
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn peer(_: &tokio::net::UnixStream) -> Result<ProcessIdentity, PeerIdentityError> {
    Err(PeerIdentityError::Unavailable)
}

/// Whether the process lives in a PID namespace below the kernel's, such as the one a
/// provider sandbox creates for each tool command. `NSpid` lists one pid per namespace
/// level from the kernel's view down to the process's own.
#[cfg(target_os = "linux")]
pub fn in_nested_pid_namespace(pid: u32) -> io::Result<bool> {
    let status =
        crate::runtime::proc_file::text(format!("/proc/{pid}/status")).map_err(classify)?;
    let levels = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))
        .ok_or_else(invalid)?
        .split_whitespace()
        .count();
    Ok(levels > 1)
}

/// Other systems have no PID namespaces.
#[cfg(not(target_os = "linux"))]
pub fn in_nested_pid_namespace(_: u32) -> io::Result<bool> {
    Ok(false)
}

/// Compare process birth in the OS clock domain. Same-tick births fail closed.
#[cfg(target_os = "linux")]
pub fn birth_cutoff() -> io::Result<u64> {
    let mut now: libc::timespec = unsafe { std::mem::zeroed() };
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz <= 0 || unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
        return Err(invalid());
    }
    Ok(now.tv_sec as u64 * hz as u64 + now.tv_nsec as u64 * hz as u64 / 1_000_000_000)
}
#[cfg(target_os = "linux")]
pub fn born_after(peer: &ProcessIdentity, cutoff: u64) -> bool {
    peer.start > cutoff
}
#[cfg(target_os = "macos")]
// libc deprecates its binding in favor of mach2; the OS API remains supported.
#[allow(deprecated)]
pub fn birth_cutoff() -> io::Result<u64> {
    let now = unsafe { libc::mach_absolute_time() };
    if now == 0 {
        return Err(invalid());
    }
    Ok(now)
}
#[cfg(target_os = "macos")]
pub fn born_after(peer: &ProcessIdentity, cutoff: u64) -> bool {
    let mut info: libc::rusage_info_v0 = unsafe { std::mem::zeroed() };
    // Both values use mach absolute time, so wall-clock corrections cannot
    // turn an old descendant into a post-admission process.
    (unsafe {
        libc::proc_pid_rusage(
            peer.pid as i32,
            libc::RUSAGE_INFO_V0,
            (&mut info as *mut libc::rusage_info_v0).cast::<libc::rusage_info_t>(),
        )
    }) == 0
        && info.ri_proc_start_abstime > cutoff
        && peer.alive()
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn birth_cutoff() -> io::Result<u64> {
    Err(invalid())
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn born_after(_: &ProcessIdentity, _: u64) -> bool {
    false
}

/// Makes `inspect` fail for one pid with an OS error, as a host out of memory or
/// descriptors does. Keyed by pid so tests running side by side do not disturb each other.
#[cfg(any(test, feature = "test-support"))]
pub mod fault {
    use super::*;
    static FAULTS: std::sync::Mutex<Vec<(u32, i32, usize)>> = std::sync::Mutex::new(Vec::new());
    #[cfg(target_os = "linux")]
    static EXE_FAULTS: std::sync::Mutex<Vec<(u32, i32)>> = std::sync::Mutex::new(Vec::new());

    pub struct Fault(u32);

    pub fn inject(pid: u32, errno: i32) -> Fault {
        inject_after(pid, 0, errno)
    }

    pub fn inject_after(pid: u32, skip: usize, errno: i32) -> Fault {
        FAULTS.lock().unwrap().push((pid, errno, skip));
        Fault(pid)
    }

    impl Drop for Fault {
        fn drop(&mut self) {
            FAULTS.lock().unwrap().retain(|(pid, _, _)| *pid != self.0);
        }
    }

    pub fn check(pid: u32) -> io::Result<()> {
        let mut faults = FAULTS.lock().unwrap();
        let Some((_, errno, remaining)) = faults.iter_mut().find(|(faulted, _, _)| *faulted == pid)
        else {
            return Ok(());
        };
        if *remaining > 0 {
            *remaining -= 1;
            return Ok(());
        }
        Err(classify(io::Error::from_raw_os_error(*errno)))
    }

    #[cfg(target_os = "linux")]
    pub struct ExeFault(u32);

    #[cfg(target_os = "linux")]
    pub fn inject_exe(pid: u32, errno: i32) -> ExeFault {
        EXE_FAULTS.lock().unwrap().push((pid, errno));
        ExeFault(pid)
    }

    #[cfg(target_os = "linux")]
    impl Drop for ExeFault {
        fn drop(&mut self) {
            EXE_FAULTS.lock().unwrap().retain(|(pid, _)| *pid != self.0);
        }
    }

    #[cfg(target_os = "linux")]
    pub fn check_exe(pid: u32) -> io::Result<()> {
        match EXE_FAULTS
            .lock()
            .unwrap()
            .iter()
            .find(|(faulted, _)| *faulted == pid)
        {
            Some((_, errno)) => Err(io::Error::from_raw_os_error(*errno)),
            None => Ok(()),
        }
    }
}

/// Spawns `current_process -> priv_parent (sh) -> session (PR_SET_DUMPABLE=0) -> shell (sh) -> child (sleep)`
/// on Linux so tests can exercise `/proc/<pid>/exe` EACCES on a same-UID non-dumpable ancestor
/// without faulting `std::process::id()`.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub struct NonDumpableTree {
    _dir: crate::test_temp_dir::TestTempDir,
    priv_child: std::process::Child,
    pub priv_parent: u32,
    pub session: u32,
    pub shell: u32,
    pub child: u32,
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
impl NonDumpableTree {
    pub fn start(label: &str) -> Self {
        let dir = crate::test_temp_dir::TestTempDir::new(label);
        let probe_script = format!(
            "import ctypes, os, pathlib, subprocess, sys; \
             d = pathlib.Path(sys.argv[1]); \
             assert ctypes.CDLL(None).prctl({}, 0, 0, 0, 0) == 0; \
             (d / 'session').write_text(f'{{os.getpid()}}\\n'); \
             subprocess.run(['sh', '-c', 'echo $$ >\"$0/shell\"; sleep 60 & echo $! >\"$0/child\"; wait', str(d)])",
            libc::PR_SET_DUMPABLE,
        );
        let priv_child = std::process::Command::new("sh")
            .args([
                "-c",
                r#"python3 -c "$0" "$KA_PROBE_DIR" >/dev/null 2>&1; true"#,
            ])
            .arg(&probe_script)
            .env("KA_PROBE_DIR", dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let priv_parent = priv_child.id();
        let read_pid = |name: &str| -> u32 {
            let path = dir.path().join(name);
            let started = std::time::Instant::now();
            loop {
                if let Some(pid) = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                {
                    return pid;
                }
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(5),
                    "{name} pid file not written"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let session = read_pid("session");
        assert_ne!(
            priv_parent, session,
            "priv_parent wrapper must stay a distinct process above session"
        );
        let shell = read_pid("shell");
        let child = read_pid("child");
        // Wait for `sleep` to finish exec so its identity is stable.
        let started = std::time::Instant::now();
        while !inspect(child).is_ok_and(|(id, _)| id.executable.ends_with("/sleep")) {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "child did not exec sleep"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Self {
            _dir: dir,
            priv_child,
            priv_parent,
            session,
            shell,
            child,
        }
    }

    /// On an unprivileged Linux host, `PR_SET_DUMPABLE(0)` causes the kernel itself to return
    /// `EACCES` on `/proc/<session>/exe`. If the test runner holds `CAP_SYS_PTRACE` (e.g. a
    /// privileged root container), inject that exact `EACCES` on `/proc/<session>/exe` so the
    /// non-dumpable boundary logic is still exercised.
    pub fn ensure_unreadable_exe(&self) -> Option<fault::ExeFault> {
        if std::fs::read_link(format!("/proc/{}/exe", self.session)).is_ok() {
            Some(fault::inject_exe(self.session, libc::EACCES))
        } else {
            None
        }
    }
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
impl Drop for NonDumpableTree {
    fn drop(&mut self) {
        for pid in [self.child, self.shell, self.session] {
            if pid > 1 {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
        let _ = self.priv_child.kill();
        let _ = self.priv_child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[tokio::test]
    async fn peer_identity_is_os_verified_and_reused_pid_or_version_fails() {
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let identity = peer(&server).unwrap();
        assert_eq!(identity.pid, std::process::id());
        assert_eq!(identity.uid, unsafe { libc::geteuid() });
        assert!(!identity.executable.is_empty());
        assert!(identity.contains(&peer(&client).unwrap()));
        let mut reused = identity.clone();
        reused.start = reused.start.wrapping_add(1);
        assert!(!reused.alive());
        assert!(!reused.contains(&identity));
        let mut different_exec = identity.clone();
        different_exec.version = different_exec.version.wrapping_add(1);
        assert!(!different_exec.alive());
        assert!(holder(&identity, u32::MAX).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row1979_a_process_whose_name_is_no_text_has_an_identity() {
        let odd = crate::runtime::proc_file::OddlyNamed::start(|_| {});
        let (identity, parent) = inspect(odd.pid()).unwrap();
        assert_eq!((identity.pid, parent), (odd.pid(), std::process::id()));
        assert!(identity.alive());
        assert!(!in_nested_pid_namespace(odd.pid()).unwrap());
    }

    #[test]
    fn descendants_name_running_children_and_grandchildren_by_identity() {
        let me = inspect(std::process::id()).unwrap().0;
        // `sh` stays the child; the `sleep` it starts is the grandchild.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & wait"])
            .spawn()
            .unwrap();
        let child_id = inspect(child.id()).unwrap().0;
        let found = std::time::Instant::now();
        let grandchild = loop {
            let below = descendants(&me);
            assert!(below.contains(&child_id));
            if let Some(grandchild) = below.iter().find(|p| p.executable.ends_with("sleep")) {
                break grandchild.clone();
            }
            assert!(found.elapsed() < Duration::from_secs(5), "no grandchild");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(!descendants(&me).contains(&me));
        assert!(descendants(&grandchild).is_empty());
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::process::Command::new("kill")
            .arg(grandchild.pid.to_string())
            .status();
    }

    #[test]
    fn every_running_process_is_listed_once_by_its_own_pid() {
        let listed = all_pids();
        assert!(listed.contains(&std::process::id()));
        let mut unique = listed.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), listed.len());
    }

    #[test]
    fn only_a_confirmed_exit_is_gone() {
        for errno in [libc::ESRCH, libc::ENOENT] {
            let error = classify(io::Error::from_raw_os_error(errno));
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "errno {errno}");
        }
        for errno in [libc::EPERM, libc::EACCES] {
            let error = classify(io::Error::from_raw_os_error(errno));
            assert_eq!(
                error.kind(),
                io::ErrorKind::PermissionDenied,
                "errno {errno}"
            );
        }
        for errno in [
            libc::ENOMEM,
            libc::ENFILE,
            libc::EMFILE,
            libc::EIO,
            libc::EINTR,
        ] {
            let error = classify(io::Error::from_raw_os_error(errno));
            assert_eq!(error.raw_os_error(), Some(errno));
        }

        let mut child = std::process::Command::new("sleep")
            .arg("600")
            .spawn()
            .unwrap();
        let identity = inspect(child.id()).unwrap().0;
        assert_eq!(identity.presence(), Presence::Present);
        for errno in [libc::ENOMEM, libc::ENFILE, libc::EMFILE, libc::EIO] {
            let _fault = fault::inject(identity.pid, errno);
            assert_eq!(identity.presence(), Presence::Unconfirmed, "errno {errno}");
            assert!(!identity.alive() && !identity.gone(), "errno {errno}");
        }
        {
            let _fault = fault::inject(identity.pid, libc::ESRCH);
            assert_eq!(identity.presence(), Presence::Gone);
        }
        assert_eq!(identity.presence(), Presence::Present);
        // A zombie has exited, whether or not its parent has collected it.
        assert!(child.id() > 1);
        child.kill().unwrap();
        let started = std::time::Instant::now();
        while !identity.gone() {
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.wait().unwrap();
        assert_eq!(identity.presence(), Presence::Gone);
    }

    #[test]
    fn ancestry_ends_below_another_users_process() {
        // A user's kernel started from an SSH or login session runs below a root-owned
        // process it can't inspect; the chain ends there instead of failing.
        let me = inspect(std::process::id()).unwrap().0;
        let chain = ancestry(&me).unwrap();
        assert_eq!(chain[0], me);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "subprocess helper: marks itself non-dumpable and spawns a shell and child"]
    fn non_dumpable_ancestor_probe() {
        let dir = std::path::PathBuf::from(std::env::var("KA_PROBE_DIR").unwrap());
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
        std::fs::write(dir.join("session"), format!("{}\n", std::process::id())).unwrap();
        let mut shell = std::process::Command::new("sh")
            .args([
                "-c",
                r#"echo $$ >"$0/shell"; sleep 60 & echo $! >"$0/child"; wait"#,
            ])
            .arg(&dir)
            .spawn()
            .unwrap();
        let _ = shell.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ancestry_ends_below_non_dumpable_ssh_session_ancestor() {
        let tree = NonDumpableTree::start("ssh-boundary");
        let _exe_guard = tree.ensure_unreadable_exe();
        // Read the UID the way inspect_linux does: a non-dumpable process's /proc dir can be root's.
        let status = std::fs::read_to_string(format!("/proc/{}/status", tree.session)).unwrap();
        let uid = status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|uids| uids.split_whitespace().next())
            .unwrap()
            .parse::<u32>()
            .unwrap();
        assert_eq!(uid, unsafe { libc::geteuid() });
        assert!(
            inspect(tree.session).is_err(),
            "a non-dumpable process must still not be directly inspectable"
        );

        let shell = inspect(tree.shell).unwrap().0;
        let child = inspect(tree.child).unwrap().0;

        // Simulate root-owned `sshd-session [priv]` above the user-owned non-dumpable
        // `sshd-session: user@pts/N`.
        {
            let _root_parent = fault::inject(tree.priv_parent, libc::EPERM);
            let chain = ancestry(&child)
                .expect("ancestry must end cleanly below a non-dumpable SSH session ancestor");
            assert_eq!(chain, vec![child.clone(), shell.clone()]);
        }

        // A transient OS error above the non-dumpable ancestor must still fail closed.
        {
            let _transient = fault::inject(tree.priv_parent, libc::ENOMEM);
            assert!(ancestry(&child).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_requester_below_its_users_non_dumpable_process_is_confirmed() {
        let tree = NonDumpableTree::start("user-manager");
        let _hidden = tree.ensure_unreadable_exe();
        let peer = inspect(tree.shell).unwrap().0;
        // A user manager has a system parent. A hidden process below another
        // inspectable user process is covered by the fail-closed test below.
        let _system_parent = fault::inject(tree.priv_parent, libc::EPERM);
        assert!(inspect(tree.session).is_err());
        assert_eq!(ancestry(&peer).unwrap(), std::slice::from_ref(&peer));
        assert_eq!(holder(&peer, peer.pid).unwrap(), peer);
        assert!(holder(&peer, tree.session).is_err());
        let _requester = fault::inject_exe(peer.pid, libc::EACCES);
        assert!(ancestry(&peer).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ancestry_fails_closed_when_non_dumpable_process_hides_user_ancestor() {
        let tree = NonDumpableTree::start("hide-ancestor");
        let _exe_guard = tree.ensure_unreadable_exe();
        let child = inspect(tree.child).unwrap().0;
        // Without a root boundary above `tree.session`, `tree.priv_parent` (same UID,
        // inspectable) sits above it: a child must not be able to hide its parent or the
        // kernel from `ancestry` by clearing `PR_SET_DUMPABLE`.
        assert!(
            ancestry(&child).is_err(),
            "a non-dumpable process with an inspectable user ancestor above it must fail closed"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn descent_is_known_across_a_process_that_hides_itself() {
        // As a provider of another kernel of the same user: that kernel hides itself.
        let tree = NonDumpableTree::start("descent");
        let _exe_guard = tree.ensure_unreadable_exe();
        let provider = inspect(tree.child).unwrap().0;
        assert!(ancestry(&provider).is_err());
        let me = inspect(std::process::id()).unwrap().0;
        assert!(descends_from(&provider, &me).unwrap());
        assert!(!descends_from(&me, &provider).unwrap());
        let mut reused = me.clone();
        reused.start += 1;
        assert!(!descends_from(&provider, &reused).unwrap());
        assert!(descends_from(&reused, &me).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ancestry_fails_closed_when_parent_proc_entry_is_absent_under_hidepid2() {
        // A genuinely absent `/proc/<pid>` must never truncate ancestry as an external
        // boundary: under `/proc` `hidepid=2`, same-UID non-dumpable children of the
        // kernel also disappear with ENOENT.
        let mut exited = std::process::Command::new("true").spawn().unwrap();
        let absent_pid = exited.id();
        assert!(exited.wait().unwrap().success());
        let err = inspect_parent(absent_pid)
            .expect_err("absent /proc/<parent> must fail closed, never return Ok(None)");
        assert_ne!(
            err.kind(),
            io::ErrorKind::NotFound,
            "absent parent must report unconfirmed rather than peer-exited"
        );

        let tree = NonDumpableTree::start("hidepid2-hidden-parent");
        let child = inspect(tree.child).unwrap().0;

        // Simulate `/proc` `hidepid=2` returning ENOENT for the same-UID non-dumpable
        // `tree.session` sitting between `tree.priv_parent` (under the kernel) and `child`.
        {
            let _hidden_session = fault::inject(tree.session, libc::ENOENT);
            let err = ancestry(&child)
                .expect_err("hidepid=2 hidden non-dumpable parent must fail closed");
            assert_ne!(
                err.kind(),
                io::ErrorKind::NotFound,
                "hidden parent must fail closed as unconfirmed, not NotFound"
            );
        }

        // Simulate `/proc` `hidepid=2` returning ENOENT for an ancestor above a
        // non-dumpable session process.
        {
            let _exe_guard = tree.ensure_unreadable_exe();
            let _hidden_parent = fault::inject(tree.priv_parent, libc::ENOENT);
            let err = ancestry(&child).expect_err(
                "hidepid=2 hidden ancestor above non-dumpable process must fail closed",
            );
            assert_ne!(
                err.kind(),
                io::ErrorKind::NotFound,
                "hidden ancestor above non-dumpable process must fail closed as unconfirmed"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_peer_credentials_classify_separate_pid_namespace_only_for_same_uid() {
        let same_uid_pid_zero = libc::ucred {
            pid: 0,
            uid: 1000,
            gid: 1000,
        };
        assert_eq!(
            classify_linux_peer_credentials(same_uid_pid_zero, 1000),
            Err(PeerIdentityError::SeparatePidNamespace)
        );

        let other_uid_pid_zero = libc::ucred {
            pid: 0,
            uid: 1001,
            gid: 1001,
        };
        assert_eq!(
            classify_linux_peer_credentials(other_uid_pid_zero, 1000),
            Err(PeerIdentityError::DifferentUser)
        );

        let other_uid_valid_pid = libc::ucred {
            pid: 4242,
            uid: 1001,
            gid: 1001,
        };
        assert_eq!(
            classify_linux_peer_credentials(other_uid_valid_pid, 1000),
            Err(PeerIdentityError::DifferentUser)
        );

        let same_uid_negative_pid = libc::ucred {
            pid: -1,
            uid: 1000,
            gid: 1000,
        };
        assert_eq!(
            classify_linux_peer_credentials(same_uid_negative_pid, 1000),
            Err(PeerIdentityError::Unavailable)
        );

        let same_uid_valid_pid = libc::ucred {
            pid: 4242,
            uid: 1000,
            gid: 1000,
        };
        assert_eq!(
            classify_linux_peer_credentials(same_uid_valid_pid, 1000),
            Ok(4242)
        );
    }

    #[test]
    fn row2882_denied_child_or_unplaced_process_returns_unknown_none() {
        let root = ProcessIdentity {
            pid: 2000,
            uid: 1000,
            start: 10,
            version: 0,
            executable: "/usr/bin/claude".to_string(),
        };
        let bash_child = ProcessIdentity {
            pid: 2001,
            uid: 1000,
            start: 11,
            version: 0,
            executable: "/usr/bin/bash".to_string(),
        };

        // Direct denied child under root must return None (unknown) so its subtree is not dropped.
        assert_eq!(
            collect_checked_descendants(
                &root,
                [
                    ScannedProcess::Known {
                        identity: root.clone(),
                        parent: 100,
                    },
                    ScannedProcess::Opaque {
                        pid: 2001,
                        parent: 2000,
                    },
                ],
            ),
            None
        );

        // Denied grandchild under a known child must also return None (unknown).
        assert_eq!(
            collect_checked_descendants(
                &root,
                [
                    ScannedProcess::Known {
                        identity: root.clone(),
                        parent: 100,
                    },
                    ScannedProcess::Known {
                        identity: bash_child,
                        parent: 2000,
                    },
                    ScannedProcess::Opaque {
                        pid: 2002,
                        parent: 2001,
                    },
                ],
            ),
            None
        );

        // A denied process that cannot even be placed in the tree must return None (unknown).
        assert_eq!(
            collect_checked_descendants(
                &root,
                [
                    ScannedProcess::Known {
                        identity: root.clone(),
                        parent: 100,
                    },
                    ScannedProcess::Unplaced,
                ],
            ),
            None
        );
    }

    #[test]
    fn row2882_unrelated_denied_process_does_not_block_checked_descendants() {
        let root = ProcessIdentity {
            pid: 2000,
            uid: 1000,
            start: 10,
            version: 0,
            executable: "/usr/bin/claude".to_string(),
        };
        let result = collect_checked_descendants(
            &root,
            [
                ScannedProcess::Known {
                    identity: root.clone(),
                    parent: 100,
                },
                // Another user's daemon placed under PID 1 has nothing to do with `root`.
                ScannedProcess::Opaque {
                    pid: 500,
                    parent: 1,
                },
                ScannedProcess::Gone,
            ],
        );
        assert_eq!(result, Some(Vec::new()));
    }
}
