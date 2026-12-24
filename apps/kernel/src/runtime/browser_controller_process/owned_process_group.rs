//! MD-2: verify membership before signaling a controller's private Unix group.
use crate::runtime::bounded_process::BoundedChildExt as _;
#[cfg(target_os = "macos")]
use crate::runtime::bounded_process::BoundedCommandExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Process {
    parent: u32,
    group: u32,
    started: String,
}

/// Starts `command` as the leader of a session of its own. A process joins a group only from inside the group's own
/// session, and a session is only inherited: every member of the child's group is then its descendant, whenever it
/// started and whoever its parent is by now. The leader itself can leave neither.
pub(super) fn lead_session(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe; a refusal fails the spawn.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

pub(super) struct OwnedProcessGroup {
    root: u32,
    known: Arc<Mutex<BTreeMap<u32, String>>>,
    /// Row 2071: whether the child leads a session of its own (`lead_session`). Until it is reaped its number, the
    /// group's, belongs to nobody else, and then the group itself proves every member.
    leads_session: bool,
    /// Whether the child was reaped. Held while the group is signaled on its own proof, and set before the reap.
    reaped: Arc<Mutex<bool>>,
    /// The last PID allocated before the previous scan: every process started since has a PID after it.
    #[cfg(target_os = "linux")]
    covered: Arc<Mutex<Option<u32>>>,
}

impl OwnedProcessGroup {
    /// `root` must be a child that is still unreaped, so its PID cannot belong
    /// to anyone else yet; its start identity is the group's anchor.
    pub(super) fn new(root: u32) -> Self {
        Self::anchored(root, false)
    }

    /// The group of a child that `lead_session` started.
    pub(super) fn of_session(root: u32) -> Self {
        Self::anchored(root, true)
    }

    fn anchored(root: u32, leads_session: bool) -> Self {
        let group = Self {
            root,
            known: Arc::new(Mutex::new(BTreeMap::new())),
            leads_session,
            reaped: Arc::default(),
            #[cfg(target_os = "linux")]
            covered: Arc::default(),
        };
        group.scan(true);
        group
    }

    fn scan(&self, anchor: bool) {
        // Two witnesses must finish recording a scan before either can use
        // its PID range. Signalling still takes a full snapshot.
        #[cfg(target_os = "linux")]
        let mut covered = self
            .covered
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        #[cfg(target_os = "linux")]
        let processes = {
            let known = self
                .known
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();
            linux_refresh(
                self.root,
                &known,
                &mut covered,
                last_allocated_pid(),
                proc_pids,
                read_proc_stat,
                thread_group_leader,
            )
        };
        #[cfg(not(target_os = "linux"))]
        let processes = snapshot(self.root);
        let Some(processes) = processes else { return };
        if let Some(leader) = processes
            .get(&self.root)
            .filter(|process| anchor && process.group == self.root)
        {
            self.known
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(self.root, leader.started.clone());
        }
        self.remember(&processes);
    }

    pub(super) fn refresh(&mut self) {
        self.scan(false);
    }

    fn remember(&self, processes: &BTreeMap<u32, Process>) {
        if self.root <= 1 || self.root > i32::MAX as u32 {
            return;
        }
        for (&pid, process) in processes {
            if process.group == self.root && self.owns(pid, processes) {
                self.known
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(pid, process.started.clone());
            }
        }
    }

    fn owns(&self, mut pid: u32, processes: &BTreeMap<u32, Process>) -> bool {
        let mut visited = BTreeSet::new();
        while pid > 1 && visited.insert(pid) {
            let Some(process) = processes.get(&pid) else {
                return false;
            };
            if process.group != self.root {
                return false;
            }
            let known = self.known.lock().unwrap_or_else(|error| error.into_inner());
            if known.get(&pid) == Some(&process.started) {
                return true;
            }
            pid = process.parent;
        }
        false
    }

    /// The same ownership for another thread.
    pub(super) fn witness(&self) -> Self {
        Self {
            root: self.root,
            known: self.known.clone(),
            leads_session: self.leads_session,
            reaped: self.reaped.clone(),
            #[cfg(target_os = "linux")]
            covered: self.covered.clone(),
        }
    }

    /// Whether the child has ended, without reaping it: its number stays its own, and with it its group's.
    pub(super) fn exited(&self) -> bool {
        *self.lock_reaped() || child_exited(self.root).unwrap_or(true)
    }

    /// Waits until the child has ended, at most `limit`, and leaves it unreaped.
    pub(super) fn wait_exited(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while !self.exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Reaps the child. Its number may belong to anyone afterwards, so from here on only recorded identities prove a
    /// member. Signal the group first: a member that nobody recorded is out of reach after this.
    pub(super) fn reap(&self, child: &mut Child) -> std::io::Result<ExitStatus> {
        *self.lock_reaped() = true;
        child.bounded_wait()
    }

    fn lock_reaped(&self) -> std::sync::MutexGuard<'_, bool> {
        self.reaped
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Ends the whole group on the group's own proof; false when it has none and the members must prove themselves.
    fn signal_session(&self) -> bool {
        let reaped = self.lock_reaped();
        // The system is asked too: a child that was reaped elsewhere holds no number.
        if !self.leads_session || *reaped || child_exited(self.root).is_err() {
            return false;
        }
        self.kill_group();
        true
    }

    /// Only for a group that is proven ours: by its session, or member by member.
    fn kill_group(&self) {
        // SAFETY: `signal` admits only a `root` that is above 1 and fits.
        unsafe {
            libc::kill(-(self.root as i32), libc::SIGKILL);
        }
    }

    pub(super) fn signal(&mut self) {
        if self.root <= 1 || self.root > i32::MAX as u32 {
            return;
        }
        if self.signal_session() {
            return;
        }
        let Some(processes) = snapshot(self.root) else {
            return;
        };
        let (owned, unproven) = self.members(&processes);
        if owned.is_empty() && unproven == 0 {
            return;
        }
        if unproven == 0 {
            self.kill_group();
        } else {
            // A member we cannot prove is ours may be a foreign process in a
            // reused group, so no group signal; end every proven member
            // by itself instead of leaking the whole tree.
            crate::logging::warn_with_fields(
                "browser_controller.group_kill",
                "browser process group holds members not proven ours; ending only the proven ones",
                serde_json::json!({ "proven": owned.len(), "unproven": unproven }),
            );
            self.end_members(&owned);
        }
    }

    fn end_members(&self, owned: &[(u32, String)]) {
        for (pid, started) in owned.iter().rev() {
            kill_member(self.root, *pid, started);
        }
    }

    /// The group members proven to descend from our child, and how many are not.
    fn members(&self, processes: &BTreeMap<u32, Process>) -> (Vec<(u32, String)>, usize) {
        let mut owned = Vec::new();
        let mut unproven = 0;
        for (&pid, process) in processes {
            if process.group != self.root {
                continue;
            }
            if self.owns(pid, processes) {
                owned.push((pid, process.started.clone()));
            } else {
                unproven += 1;
            }
        }
        (owned, unproven)
    }
}

/// Ends `pid` only while it still has the start identity recorded for it and
/// still belongs to `root`'s group: the snapshot it came from is no authority
/// once the member may have exited and its PID been reused. On Linux a pidfd
/// pins the process before the identity is read, so a later reuse of the PID
/// cannot receive the signal.
fn kill_member(root: u32, pid: u32, started: &str) {
    let Ok(raw) = i32::try_from(pid) else { return };
    if raw <= 1 {
        return;
    }
    #[cfg(target_os = "linux")]
    match pidfd_open(raw) {
        Ok(pinned) => {
            if still_member(root, pid, started) {
                use std::os::fd::AsRawFd;
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        pinned.as_raw_fd(),
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
            return;
        }
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return,
        // A kernel without pidfd: check, then signal by number.
        Err(_) => {}
    }
    if still_member(root, pid, started) {
        unsafe {
            libc::kill(raw, libc::SIGKILL);
        }
    }
}

#[cfg(target_os = "linux")]
fn pidfd_open(pid: i32) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) })
}

fn still_member(root: u32, pid: u32, started: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        read_proc_stat(pid)
            .ok()
            .and_then(|stat| linux_identity(&stat))
            .is_some_and(|process| process.group == root && process.started == started)
    }
    #[cfg(not(target_os = "linux"))]
    {
        snapshot(root)
            .and_then(|processes| {
                processes
                    .get(&pid)
                    .map(|process| process.started == started)
            })
            .unwrap_or(false)
    }
}

/// Whether our child `pid` has exited, without reaping it. An error means that it is not our unreaped child.
fn child_exited(pid: u32) -> std::io::Result<bool> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    loop {
        // SAFETY: siginfo_t is plain data the system fills; WNOWAIT leaves the child unreaped.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) } == 0 {
            return Ok(info.si_signo != 0);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(target_os = "linux")]
fn last_allocated_pid() -> Option<u32> {
    std::fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .nth(4)?
        .parse()
        .ok()
}

/// More new PIDs than this since the previous scan read /proc whole instead.
#[cfg(target_os = "linux")]
const NEW_PIDS_READ_ONE_BY_ONE: u32 = 4096;

/// The processes that joined group `root` since the previous scan, with the recorded members that prove them.
/// Linux hands out PIDs in increasing order until they wrap, so every process started since the previous
/// scan has a PID in (`covered`, `allocated`]: only those are read, and nothing else when none joined. A
/// first scan, a wrap or a long gap lists /proc. Never cache a signal decision: signal() still scans ALL
/// current identities, rejecting foreign/reused members before any kill.
#[cfg(target_os = "linux")]
fn linux_refresh(
    root: u32,
    known: &BTreeMap<u32, String>,
    covered: &mut Option<u32>,
    allocated: Option<u32>,
    list: impl FnOnce() -> Option<BTreeSet<u32>>,
    read_stat: impl Fn(u32) -> std::io::Result<String>,
    leader: impl Fn(u32) -> bool,
) -> Option<BTreeMap<u32, Process>> {
    if root <= 1 || root > i32::MAX as u32 {
        return None;
    }
    let fresh: Vec<u32> = match (*covered, allocated) {
        (Some(from), Some(to)) if from <= to && to - from <= NEW_PIDS_READ_ONE_BY_ONE => {
            (from + 1..=to).collect()
        }
        _ => list()?.into_iter().collect(),
    };
    let mut processes = linux_members(
        root,
        fresh.into_iter().filter(|pid| !known.contains_key(pid)),
        &read_stat,
    )?;
    // A thread is readable under /proc by its id too, but it is not a process of the group.
    processes.retain(|pid, _| leader(*pid));
    if processes.is_empty() {
        *covered = allocated;
        return Some(processes);
    }
    let recorded = linux_members(
        root,
        std::iter::once(root).chain(known.keys().copied()),
        &read_stat,
    )?;
    processes.extend(recorded);
    *covered = allocated;
    Some(processes)
}

/// Whether `pid` is a process rather than one of its threads.
#[cfg(target_os = "linux")]
fn thread_group_leader(pid: u32) -> bool {
    crate::runtime::proc_file::text(format!("/proc/{pid}/status")).is_ok_and(|status| {
        status
            .lines()
            .find_map(|line| line.strip_prefix("Tgid:"))
            .and_then(|tgid| tgid.trim().parse::<u32>().ok())
            == Some(pid)
    })
}

#[cfg(target_os = "linux")]
fn proc_pids() -> Option<BTreeSet<u32>> {
    let mut pids = BTreeSet::new();
    for entry in std::fs::read_dir("/proc").ok()? {
        if let Some(pid) = entry
            .ok()?
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        {
            pids.insert(pid);
        }
    }
    Some(pids)
}

#[cfg(target_os = "linux")]
fn read_proc_stat(pid: u32) -> std::io::Result<String> {
    read_stat_file(std::path::Path::new(&format!("/proc/{pid}/stat")))
}

/// A process name may hold bytes that are not UTF-8. It is not used here, and it must not make the
/// scan fail: one such process anywhere on the machine would leave every group unsignaled.
#[cfg(target_os = "linux")]
fn read_stat_file(path: &std::path::Path) -> std::io::Result<String> {
    std::fs::read(path).map(|stat| String::from_utf8_lossy(&stat).into_owned())
}

/// Members of group `root` among `pids`. A process that exits while it is read
/// is gone, not a reason to discard the whole scan and leave the group
/// unsignaled: it reports ENOENT, ESRCH when the open or read was already in
/// flight, or state X with parent 0 and group -1 once past exit.
#[cfg(target_os = "linux")]
fn linux_members(
    root: u32,
    pids: impl Iterator<Item = u32>,
    read_stat: impl Fn(u32) -> std::io::Result<String>,
) -> Option<BTreeMap<u32, Process>> {
    let mut processes = BTreeMap::new();
    for pid in pids {
        let stat = match read_stat(pid) {
            Ok(stat) => stat,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue;
            }
            Err(_) => return None,
        };
        if exited(&stat) {
            continue;
        }
        let process = linux_identity(&stat)?;
        if process.group == root {
            processes.insert(pid, process);
        }
    }
    Some(processes)
}

#[cfg(target_os = "linux")]
fn exited(stat: &str) -> bool {
    stat.rsplit_once(')')
        .is_some_and(|(_, tail)| tail.trim_start().starts_with(['X', 'x']))
}

fn snapshot(root: u32) -> Option<BTreeMap<u32, Process>> {
    if root <= 1 || root > i32::MAX as u32 {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        // MD-DISPLAY-02/04: no ps subprocess on every controller RPC. Read only
        // public numeric identity fields; signaling still takes a fresh, full
        // membership snapshot and rejects foreign/reused group members.
        linux_members(root, proc_pids()?.into_iter(), read_proc_stat)
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Numeric IDs and start time only; never command lines or environment.
        let output = crate::process_spawn::command("ps")
            .args(["-axo", "pid=,ppid=,pgid=,lstart="])
            .bounded_output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout)
            .ok()?
            .lines()
            .map(|line| {
                let mut fields = line.split_whitespace();
                let pid = fields.next()?.parse().ok()?;
                let parent = fields.next()?.parse().ok()?;
                let group = fields.next()?.parse().ok()?;
                if group != root {
                    return Some((
                        pid,
                        Process {
                            parent,
                            group,
                            started: String::new(),
                        },
                    ));
                }
                let started = fields.collect::<Vec<_>>().join(" ");
                if started.is_empty() {
                    return None;
                }
                Some((
                    pid,
                    Process {
                        parent,
                        group,
                        started,
                    },
                ))
            })
            .collect()
    }
}

#[cfg(target_os = "linux")]
fn linux_identity(stat: &str) -> Option<Process> {
    let fields = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    Some(Process {
        parent: fields.get(1)?.parse().ok()?,
        group: fields.get(2)?.parse().ok()?,
        started: fields.get(19)?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn row1979_a_process_whose_name_is_no_text_is_told_from_a_thread() {
        let odd = crate::runtime::proc_file::OddlyNamed::start(|_| {});
        assert!(thread_group_leader(odd.pid()));
    }

    #[test]
    fn md2_group_membership_rejects_foreign_reused_and_unsafe_ids() {
        let mut group = OwnedProcessGroup {
            root: 42,
            known: Arc::new(Mutex::new(BTreeMap::new())),
            leads_session: false,
            reaped: Arc::default(),
            #[cfg(target_os = "linux")]
            covered: Arc::default(),
        };
        let mut processes = BTreeMap::from([
            (
                42,
                Process {
                    parent: 2,
                    group: 42,
                    started: "root".into(),
                },
            ),
            (
                43,
                Process {
                    parent: 42,
                    group: 42,
                    started: "child".into(),
                },
            ),
            (
                44,
                Process {
                    parent: 1,
                    group: 42,
                    started: "foreign".into(),
                },
            ),
        ]);
        group.known.lock().unwrap().insert(42, "root".to_string());
        group.remember(&processes);
        assert!(group.owns(43, &processes));
        assert!(!group.owns(44, &processes));
        processes.remove(&42);
        processes.get_mut(&43).unwrap().parent = 1;
        assert!(group.owns(43, &processes), "recorded orphan remains owned");
        processes.get_mut(&43).unwrap().started = "reused".into();
        assert!(!group.owns(43, &processes));
        group.root = 1;
        group.remember(&processes);
        assert!(!group.owns(1, &processes));
    }
    #[test]
    fn a_session_group_proves_its_members_only_until_its_leader_is_reaped() {
        // The leader ends at once and leaves one process behind, which nobody recorded.
        for reaped in [false, true] {
            let mut command = Command::new("sh");
            command
                .args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!; read _"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped());
            lead_session(&mut command);
            let mut child = command.spawn().unwrap();
            let mut group = OwnedProcessGroup::of_session(child.id());
            group.known.lock().unwrap().clear();
            let mut line = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(child.stdout.take().unwrap()),
                &mut line,
            )
            .unwrap();
            let left: i32 = line.trim().parse().unwrap();
            assert!(!group.exited());
            drop(child.stdin.take());
            group.wait_exited(Duration::from_secs(5));
            assert!(group.exited());
            if reaped {
                assert!(group.reap(&mut child).is_ok());
            }
            assert!(left > 1);
            group.signal();
            std::thread::sleep(Duration::from_millis(200));
            // SAFETY: signal 0 only asks; the test's own process ends below.
            let survived = unsafe { libc::kill(left, 0) } == 0
                && snapshot(child.id()).is_some_and(|members| {
                    members.contains_key(&(left as u32)) && !zombie(left as u32)
                });
            if survived {
                unsafe { libc::kill(left, libc::SIGKILL) };
            }
            assert!(group.reap(&mut child).is_ok());
            assert_eq!(
                survived, reaped,
                "a group whose number is no longer ours is not signaled"
            );
        }
    }

    fn zombie(pid: u32) -> bool {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim_start()
            .starts_with('Z')
    }

    #[test]
    fn an_unrecorded_root_pid_is_not_owned() {
        // After the controller is reaped its PID can belong to a foreign group
        // leader; only a start identity recorded while it was our child counts.
        let group = OwnedProcessGroup {
            root: 42,
            known: Arc::new(Mutex::new(BTreeMap::new())),
            leads_session: false,
            reaped: Arc::default(),
            #[cfg(target_os = "linux")]
            covered: Arc::default(),
        };
        let processes = BTreeMap::from([(
            42,
            Process {
                parent: 7,
                group: 42,
                started: "foreign".into(),
            },
        )]);
        assert!(!group.owns(42, &processes));
        assert_eq!(group.members(&processes), (Vec::new(), 1));
    }
    #[test]
    fn an_unproven_member_does_not_hide_the_proven_ones() {
        let group = OwnedProcessGroup {
            root: 42,
            known: Arc::new(Mutex::new(BTreeMap::from([
                (42, "root".to_string()),
                (43, "child".to_string()),
            ]))),
            leads_session: false,
            reaped: Arc::default(),
            #[cfg(target_os = "linux")]
            covered: Arc::default(),
        };
        let member = |parent, started: &str| Process {
            parent,
            group: 42,
            started: started.into(),
        };
        let processes = BTreeMap::from([
            (42, member(2, "root")),
            (43, member(42, "child")),
            (44, member(1, "reparented-before-seen")),
        ]);
        assert_eq!(
            group.members(&processes),
            (vec![(42, "root".into()), (43, "child".into())], 1)
        );
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn a_replaced_member_is_not_signalled_after_enumeration() {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        unsafe {
            command.pre_exec(|| match libc::setsid() {
                -1 => Err(std::io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        let mut child = command.spawn().unwrap();
        let root = child.id();
        let group = OwnedProcessGroup::new(root);
        let started = snapshot(root).unwrap()[&root].started.clone();
        // The PID now belongs to a process other than the one enumerated.
        group.end_members(&[(root, format!("{started}-replaced"))]);
        std::thread::sleep(Duration::from_millis(200));
        let survived = child.try_wait().unwrap().is_none();
        if survived {
            group.end_members(&[(root, started)]);
        }
        let ended = child.wait().is_ok();
        assert!(
            survived,
            "a member with another start identity was signalled"
        );
        assert!(ended);
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn md4_scan_skips_a_process_that_exits_while_it_is_read() {
        let stat =
            |group: u32| format!("1 (x) S 1 {group} {group} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7 0");
        // A task past exit: state X, parent 0, group -1 (not a valid group id).
        let exiting = "1 (x y)) X 0 -1 -1 0 -1 4227084 83 0 0 0 0 0 0 0 20 0 0 0 7 0";
        let members = linux_members(42, [42, 43].into_iter(), |pid| match pid {
            43 => Ok(exiting.to_string()),
            _ => Ok(stat(42)),
        });
        assert_eq!(
            members.map(|members| members.into_keys().collect::<Vec<_>>()),
            Some(vec![42]),
            "a process past exit must not abort the scan"
        );
        for vanished in [libc::ENOENT, libc::ESRCH] {
            let members = linux_members(42, [42, 43, 44].into_iter(), |pid| match pid {
                43 => Err(std::io::Error::from_raw_os_error(vanished)),
                44 => Ok(stat(99)),
                _ => Ok(stat(42)),
            });
            assert_eq!(
                members.map(|members| members.into_keys().collect::<Vec<_>>()),
                Some(vec![42]),
                "a process reaped mid-read (errno {vanished}) must not abort the scan"
            );
        }
        assert!(
            linux_members(42, [43].into_iter(), |_| Err(
                std::io::Error::from_raw_os_error(libc::EACCES)
            ))
            .is_none(),
            "an unreadable member still fails closed"
        );
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn the_scan_reads_past_a_process_name_that_is_not_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stat");
        let mut stat = b"43 (a) \xff) S 42 42 42".to_vec();
        stat.extend(b" 0".repeat(15));
        stat.extend(b" 7 0");
        std::fs::write(&file, stat).unwrap();
        let members = linux_members(42, [43].into_iter(), |_| read_stat_file(&file)).unwrap();
        assert_eq!(members[&43].parent, 42);
        assert_eq!(members[&43].started, "7");
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refresh_reads_only_the_pids_allocated_since_the_previous_scan() {
        let stat = |parent: u32, group: u32| {
            format!("1 (x) S {parent} {group} {group} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7 0")
        };
        let reads = std::cell::RefCell::new(Vec::new());
        let read = |pid: u32| {
            reads.borrow_mut().push(pid);
            Ok(match pid {
                42 => stat(1, 42),
                104 => stat(42, 42),
                _ => stat(1, pid),
            })
        };
        let mut covered = None;
        let first = linux_refresh(
            42,
            &BTreeMap::new(),
            &mut covered,
            Some(100),
            || Some(BTreeSet::from([1, 42, 90])),
            read,
            |_| true,
        )
        .unwrap();
        assert_eq!(first.into_keys().collect::<Vec<_>>(), vec![42]);
        reads.borrow_mut().clear();
        let known = BTreeMap::from([(42, "7".to_string())]);
        let quiet = linux_refresh(
            42,
            &known,
            &mut covered,
            Some(103),
            || panic!("a scan after the first one must not list /proc"),
            read,
            |_| true,
        )
        .unwrap();
        assert!(
            quiet.is_empty(),
            "foreign processes leave the group as it is"
        );
        assert_eq!(
            *reads.borrow(),
            vec![101, 102, 103],
            "only the new PIDs are read"
        );
        reads.borrow_mut().clear();
        let joined = linux_refresh(
            42,
            &known,
            &mut covered,
            Some(104),
            || panic!("a scan after the first one must not list /proc"),
            read,
            |_| true,
        )
        .unwrap();
        assert_eq!(
            joined.into_keys().collect::<Vec<_>>(),
            vec![42, 104],
            "a new child is proven through its parent"
        );
        reads.borrow_mut().clear();
        let thread = linux_refresh(
            42,
            &known,
            &mut covered,
            Some(105),
            || None,
            |_| Ok(stat(42, 42)),
            |pid| pid != 105,
        )
        .unwrap();
        assert!(
            thread.is_empty(),
            "a thread of a member is not a process of the group"
        );
        for (from, to) in [(100, 99), (100, 100 + 5000)] {
            let mut covered = Some(from);
            let listed = std::cell::Cell::new(false);
            linux_refresh(
                42,
                &known,
                &mut covered,
                Some(to),
                || {
                    listed.set(true);
                    Some(BTreeSet::new())
                },
                read,
                |_| true,
            )
            .unwrap();
            assert!(
                listed.get(),
                "a wrapped or long gap ({from} -> {to}) lists /proc"
            );
            assert_eq!(covered, Some(to));
        }
    }
    #[test]
    #[cfg(target_os = "linux")]
    fn a_witness_continues_the_last_complete_scan() {
        let tracker = OwnedProcessGroup {
            root: 42,
            known: Arc::new(Mutex::new(BTreeMap::from([(42, "7".to_string())]))),
            leads_session: false,
            reaped: Arc::default(),
            covered: Arc::new(Mutex::new(Some(100))),
        };
        let reader = tracker.witness();
        let read = |pid| {
            Ok(format!(
                "1 (x) S {} 42 42 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 7 0",
                if pid == 42 { 1 } else { 42 }
            ))
        };
        let scan = |group: &OwnedProcessGroup, end, fail_parent| {
            let mut covered = group.covered.lock().unwrap();
            let known = group.known.lock().unwrap().clone();
            let processes = linux_refresh(
                group.root,
                &known,
                &mut covered,
                Some(end),
                || panic!("a witness must reuse the completed scan"),
                |pid| {
                    if fail_parent && pid == 42 {
                        Err(std::io::ErrorKind::Interrupted.into())
                    } else {
                        read(pid)
                    }
                },
                |_| true,
            )?;
            group.remember(&processes);
            Some(())
        };
        assert_eq!(scan(&tracker, 101, false), Some(()));
        assert_eq!(*reader.covered.lock().unwrap(), Some(101));
        assert_eq!(scan(&reader, 102, true), None);
        assert_eq!(*tracker.covered.lock().unwrap(), Some(101));
        assert_eq!(scan(&reader, 102, false), Some(()));
        assert_eq!(*tracker.covered.lock().unwrap(), Some(102));
        assert!(tracker.known.lock().unwrap().contains_key(&102));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn md_display_proc_identity_handles_commands_and_checks_start_time() {
        let stat = "42 (command ) with spaces) S 2 42 42 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 12345 0";
        let process = linux_identity(stat).unwrap();
        assert_eq!(process.parent, 2);
        assert_eq!(process.group, 42);
        assert_eq!(process.started, "12345");
        assert!(linux_identity("42 (broken) S 2").is_none());
        let before = last_allocated_pid().unwrap();
        crate::process_spawn::command("true").status().unwrap();
        assert_ne!(
            last_allocated_pid().unwrap(),
            before,
            "a new process allocates a PID"
        );
        for root in [0, 1, u32::MAX] {
            assert!(snapshot(root).is_none());
        }
        let root = std::process::id();
        let processes = snapshot(root);
        if let Some(processes) = processes {
            assert!(processes.values().all(|process| process.group == root));
        }
    }
}
