//! Every provider process runs inside its run's containment, so neither
//! stopping a run nor stopping the kernel needs a record of its processes.
//!
//! Linux: the kernel owns a delegated cgroup v2, `root`, which it makes inside
//! the cgroup it was started in. Its own process lives in the leaf
//! `root/kernel` (cgroup v2 allows processes only in leaves once
//! controllers are enabled), and every run gets a cgroup under `root/runs`
//! that its children join before they exec. A child between fork and that
//! join is still in `root/kernel`. The stop deadline writes `cgroup.kill` of
//! `root` once: the kernel ends every run, every child not yet in one, and
//! itself, with no census, no new descriptor, no lock and no wait.
//!
//! macOS has no cgroups: each run is its own session and process group. Its
//! leader stays unreaped until the run's record allows it: while it is held,
//! its PID names the run's group and session, and the stop and the deadline
//! kill that group and the other groups of the session (a terminal's jobs).
//! After its reap only members verified by PID and start, and what they
//! started, are signalled. A descendant that calls `setsid` itself and whose
//! parent already left is outside the session and escapes them.
#[cfg(target_os = "linux")]
pub use linux::{end_everything, existing_runs, root, runs};
#[cfg(target_os = "linux")]
pub use linux::{end_runs, establish};
#[cfg(target_os = "macos")]
pub use macos::end_runs;
#[cfg(all(any(test, feature = "test-support"), target_os = "macos"))]
pub use macos::CENSUS_FAILS;
#[cfg(target_os = "macos")]
pub use macos::{
    all_processes, end_everything, group_members, held_leader, process, still_present,
    GroupHandover, Process, RunGroup,
};

/// Why a kernel without its own cgroup starts no provider, and what fixes it.
pub const REFUSAL: &str = "This kernel has no cgroup of its own to contain provider processes, so it starts none. Start it with its systemd unit (Delegate=yes), or start a hand-run kernel with: systemd-run --user --scope -p Delegate=yes <command>";

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    /// The leaf the kernel's own process lives in. A kernel moves itself there
    /// at start, and a hot reload, which keeps the PID, finds itself there.
    const KERNEL_LEAF: &str = "kernel";

    /// The kernel's own cgroup, made inside the one it was started in and
    /// named by its PID, which a hot reload keeps: two kernels started in one
    /// cgroup never share it. Never the cgroup it was started in, whose
    /// `cgroup.kill` belongs to whoever delegated it (a systemd unit's
    /// `DelegateSubgroup=kernel` included) and would end its launcher too.
    fn own_root() -> String {
        format!("chariox-{}", std::process::id())
    }

    struct Root {
        path: PathBuf,
        /// Opened at start: the deadline needs no free descriptor.
        kill: OwnedFd,
    }

    static ROOT: OnceLock<Result<Root, String>> = OnceLock::new();

    /// Takes the kernel's own cgroup; called once at start, before any child.
    /// Without it the kernel still starts, but refuses every provider launch.
    pub fn establish() -> Result<(), String> {
        ROOT.get_or_init(|| {
            own_cgroup()
                .and_then(|own| take(&own))
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
    }

    fn established() -> io::Result<&'static Root> {
        establish().map_err(|cause| io::Error::other(format!("{} ({cause})", super::REFUSAL)))?;
        Ok(ROOT
            .get()
            .and_then(|root| root.as_ref().ok())
            .expect("established above"))
    }

    /// The kernel's own delegated cgroup.
    pub fn root() -> io::Result<&'static Path> {
        Ok(&established()?.path)
    }

    /// Where the runs' cgroups live.
    pub fn runs() -> io::Result<PathBuf> {
        Ok(established()?.path.join("runs"))
    }

    /// Where the runs' cgroups live, if containment has already been established.
    pub fn existing_runs() -> Option<PathBuf> {
        ROOT.get()
            .and_then(|root| root.as_ref().ok())
            .map(|root| root.path.join("runs"))
    }

    /// The stop deadline: one write on a descriptor opened at start ends every
    /// run, every child not yet in one and this process. Nothing here can
    /// block, allocate or need a descriptor.
    pub fn end_everything() {
        if let Some(Ok(root)) = ROOT.get() {
            // SAFETY: a valid descriptor and a one-byte buffer that outlives the call.
            unsafe { libc::write(root.kill.as_raw_fd(), b"1".as_ptr().cast(), 1) };
        }
    }

    /// A stop that finished in time: what a run started and nothing stopped
    /// (a start queued when the stop began) ends with the kernel.
    pub fn end_runs() {
        if let Some(Ok(root)) = ROOT.get() {
            let _ = std::fs::write(root.path.join("runs/cgroup.kill"), "1");
        }
    }

    fn own_cgroup() -> io::Result<PathBuf> {
        let current = std::fs::read_to_string("/proc/self/cgroup")?;
        let relative = current
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .ok_or_else(|| io::Error::other("the kernel is in no cgroup v2 hierarchy"))?;
        Ok(Path::new("/sys/fs/cgroup").join(relative.trim().trim_start_matches('/')))
    }

    fn take(own: &Path) -> io::Result<Root> {
        let name = own_root();
        let root = match own.parent() {
            // A hot reload: this PID already took its cgroup.
            Some(parent)
                if own.file_name() == Some(KERNEL_LEAF.as_ref())
                    && parent.file_name() == Some(name.as_ref()) =>
            {
                parent.to_path_buf()
            }
            _ => {
                // A cgroup of its own inside the one it was started in, which may
                // also hold its launcher (a shell, a supervisor): the deadline
                // ends the kernel's, never the launcher.
                let root = own.join(&name);
                create(&root)?;
                let leaf = root.join(KERNEL_LEAF);
                create(&leaf)?;
                // "0" moves the writing process, with all its threads.
                std::fs::write(leaf.join("cgroup.procs"), "0").map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("cannot move into {}: {error}", leaf.display()),
                    )
                })?;
                // Alone where it started (its launcher exec'd it), the controllers
                // can reach its own cgroup; with a launcher beside it they cannot.
                let _ = enable_controllers(own);
                root
            }
        };
        let kill = std::fs::OpenOptions::new()
            .write(true)
            .open(root.join("cgroup.kill"))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("cannot open {}/cgroup.kill: {error}", root.display()),
                )
            })?;
        // Only the parent of the leaves gets controllers: the kernel's leaf and
        // `runs` share them; `runs` gives its own (see process_resources).
        if let Err(error) = enable_controllers(&root) {
            crate::logging::warn_with_fields(
                "runtime.containment",
                "agent work shares no CPU or memory limits of its own; give the kernel's service Delegate=yes",
                serde_json::json!({"root": root.display().to_string(), "error": error.to_string()}),
            );
        }
        create(&root.join("runs"))?;
        Ok(Root {
            path: root,
            kill: kill.into(),
        })
    }

    fn create(path: &Path) -> io::Result<()> {
        match std::fs::create_dir(path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(io::Error::new(
                error.kind(),
                format!("cannot create {}: {error}", path.display()),
            )),
            _ => Ok(()),
        }
    }

    fn enable_controllers(root: &Path) -> io::Result<()> {
        let available = std::fs::read_to_string(root.join("cgroup.controllers"))?;
        let enabled = std::fs::read_to_string(root.join("cgroup.subtree_control"))?;
        for name in ["cpu", "memory", "pids"] {
            let has = |list: &str| list.split_whitespace().any(|item| item == name);
            if has(&available) && !has(&enabled) {
                std::fs::write(root.join("cgroup.subtree_control"), format!("+{name}"))?;
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io;
    use std::sync::{Arc, Mutex, PoisonError, Weak};

    use crate::runtime::process_resources::Signal;

    /// `sys/proc_info.h`: process is the session leader (`PROC_FLAG_SLEADER`).
    const PROC_FLAG_SLEADER: u32 = 0x20;

    /// What macOS reports of one process, a zombie included.
    #[derive(Clone, Copy, Debug)]
    pub struct Process {
        pub group: u32,
        pub parent: u32,
        pub session_leader: bool,
        /// The raw wait status a zombie holds until its parent reaps it.
        pub exit_status: Option<i32>,
        /// Microseconds since the epoch: with the PID it tells this process
        /// from a later one that got the same PID.
        pub start: u64,
        pub exited: bool,
    }

    /// `pid`'s group and start; ESRCH once it is reaped.
    pub fn process(pid: u32) -> io::Result<Process> {
        // With 0 the kernel skips zombies (ESRCH): an unreaped leader would
        // read as gone. 1 finds them too (xnu proc_info.c, `findzomb`).
        const ZOMBIES_TOO: u64 = 1;
        let pid = libc::c_int::try_from(pid)
            .ok()
            .filter(|pid| *pid > 1)
            .ok_or_else(|| io::Error::other("reserved process target"))?;
        // SAFETY: proc_bsdinfo is plain data, and the kernel writes at most `size` bytes into it.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                ZOMBIES_TOO,
                std::ptr::addr_of_mut!(info).cast(),
                size,
            )
        };
        if read != size {
            return Err(if read <= 0 {
                io::Error::last_os_error()
            } else {
                io::Error::other("short process identity")
            });
        }
        let exited = info.pbi_status == libc::SZOMB;
        Ok(Process {
            group: info.pbi_pgid,
            parent: info.pbi_ppid,
            session_leader: (info.pbi_flags & PROC_FLAG_SLEADER) != 0,
            exit_status: exited.then_some(info.pbi_xstatus as i32),
            start: info
                .pbi_start_tvsec
                .saturating_mul(1_000_000)
                .saturating_add(info.pbi_start_tvusec),
            exited,
        })
    }

    /// The PIDs in process group `group`, zombies included.
    pub fn group_members(group: u32) -> io::Result<Vec<u32>> {
        // sys/proc_info.h
        const PROC_PGRP_ONLY: u32 = 2;
        list(PROC_PGRP_ONLY, group)
    }

    /// The PIDs of every process.
    pub fn all_processes() -> io::Result<Vec<u32>> {
        // sys/proc_info.h
        const PROC_ALL_PIDS: u32 = 1;
        list(PROC_ALL_PIDS, 0)
    }

    fn list(kind: u32, info: u32) -> io::Result<Vec<u32>> {
        let mut capacity = 64;
        loop {
            let mut pids = vec![0 as libc::c_int; capacity];
            let bytes = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice()))
                .map_err(io::Error::other)?;
            // libproc answers 0 both for no process and for a failed call;
            // only errno tells a failure from an empty group.
            // SAFETY: errno is this thread's own.
            unsafe { *libc::__error() = 0 };
            // SAFETY: the kernel writes at most `bytes` into `pids`.
            let filled =
                unsafe { libc::proc_listpids(kind, info, pids.as_mut_ptr().cast(), bytes) };
            let failure = io::Error::last_os_error();
            let Ok(filled) = usize::try_from(filled) else {
                return Err(failure);
            };
            if filled == 0 && failure.raw_os_error() != Some(0) {
                return Err(failure);
            }
            let count = filled / std::mem::size_of::<libc::c_int>();
            if count < capacity {
                return Ok(pids[..count]
                    .iter()
                    .filter_map(|pid| u32::try_from(*pid).ok())
                    .filter(|pid| *pid > 0)
                    .collect());
            }
            capacity *= 2;
        }
    }

    /// The runs whose leader was recorded, by leader PID: the stop deadline
    /// ends each through its own state. The lock is held only to add, drop
    /// or copy entries.
    static GROUPS: Mutex<BTreeMap<u32, Weak<Mutex<State>>>> = Mutex::new(BTreeMap::new());

    /// A run's leader: its first process leads a session and group of its
    /// own, recorded with its start so a later process with its PID is never
    /// taken for it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Leader {
        pid: u32,
        start: u64,
    }

    impl Leader {
        /// Whether the recorded leader is still this process, running or
        /// unreaped: while it is, its PID, and so its group's and session's
        /// ID, can name no other process. Once it is reaped only verified
        /// members are signalled, never a group by its ID. False only when a
        /// read confirms it was reaped or its PID names another process; a
        /// read that failed is an error.
        fn held(&self) -> io::Result<bool> {
            #[cfg(any(test, feature = "test-support"))]
            if fails_once(&LEADER_READS_FAIL, self.pid.into()) {
                return Err(io::Error::from_raw_os_error(libc::EMFILE));
            }
            match process(self.pid) {
                Ok(found) => Ok(found.start == self.start && found.group == self.pid),
                Err(error) if gone(&error) => Ok(false),
                Err(error) => Err(error),
            }
        }
    }

    #[derive(Default)]
    struct State {
        leader: Option<Leader>,
        /// A leader recorded while its first read failed: it is read again
        /// before any use, and until then nothing of the run counts as over.
        unread: Option<u32>,
        /// Members of the leader's session, by PID and start, as read while
        /// the leader was held: after its reap only these and what they
        /// started are signalled.
        members: BTreeMap<u32, u64>,
    }

    impl State {
        /// The run's leader, reading one whose earlier read failed again: an
        /// error while it cannot be read, never a run without a leader. Its
        /// owner holds it unreaped meanwhile (`before_reap` refuses), so the
        /// read finds the process it spawned.
        fn leader(&mut self) -> io::Result<Option<Leader>> {
            if let Some(pid) = self.unread {
                #[cfg(any(test, feature = "test-support"))]
                if RECORD_READ_FAILS.with(|fails| fails.replace(false)) {
                    return Err(io::Error::from_raw_os_error(libc::EMFILE));
                }
                match process(pid) {
                    Ok(found) => {
                        self.unread = None;
                        if found.group == pid {
                            self.leader = Some(Leader {
                                pid,
                                start: found.start,
                            });
                        }
                    }
                    Err(error) if gone(&error) => self.unread = None,
                    Err(error) => return Err(error),
                }
            }
            Ok(self.leader)
        }
    }

    /// A run's process group and session, the macOS side of the run's record
    /// (`runtime::process_resources`).
    #[derive(Default)]
    pub struct RunGroup(Arc<Mutex<State>>);

    /// A run's group as a hot reload hands it over: its leader, unreaped
    /// through the exec, with the start it was verified with (none while its
    /// read failed), and the members noted while it was held.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    pub struct GroupHandover {
        leader: u32,
        start: Option<u64>,
        members: BTreeMap<u32, u64>,
    }

    impl RunGroup {
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// `leader` was spawned as the leader of a new session; the caller
        /// still holds it unreaped, so this reads the process it started.
        pub fn record(&self, leader: u32) {
            GROUPS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(leader, Arc::downgrade(&self.0));
            let mut state = self.state();
            let previous = state
                .leader
                .take()
                .map(|previous| previous.pid)
                .or(state.unread);
            state.members.clear();
            state.unread = Some(leader);
            // A read that fails now is tried again on the run's next use.
            let _ = state.leader();
            if let Some(previous) = previous.filter(|previous| *previous != leader) {
                forget(previous);
            }
        }

        /// What the next program needs to end the run (`adopt`); none for
        /// a run with no leader.
        pub fn hand_over(&self) -> Option<GroupHandover> {
            let state = self.state();
            let (leader, start) = match (state.leader, state.unread) {
                (Some(leader), _) => (leader.pid, Some(leader.start)),
                (None, Some(unread)) => (unread, None),
                (None, None) => return None,
            };
            Some(GroupHandover {
                leader,
                start,
                members: state.members.clone(),
            })
        }

        /// The run the previous program handed over (`hand_over`): the exec
        /// kept its leader this program's unreaped child, so its group's and
        /// session's IDs still name it. A leader whose start was never read
        /// is taken only while it still is that child: the previous program
        /// may have reaped it after the handover was written, and its PID may
        /// name another process since. Without it, only the noted members
        /// are signalled, never a group by its ID.
        pub fn adopt(handover: GroupHandover) -> Self {
            let group = Self(Arc::new(Mutex::new(State {
                leader: handover.start.map(|start| Leader {
                    pid: handover.leader,
                    start,
                }),
                unread: handover
                    .start
                    .is_none()
                    .then_some(handover.leader)
                    .filter(|leader| unreaped_child(*leader)),
                members: handover.members,
            })));
            GROUPS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(handover.leader, Arc::downgrade(&group.0));
            group
        }

        /// A run whose leader was recorded with `start`.
        #[cfg(any(test, feature = "test-support"))]
        pub fn recorded(leader: u32, start: u64) -> Self {
            Self(Arc::new(Mutex::new(State {
                leader: Some(Leader { pid: leader, start }),
                ..State::default()
            })))
        }

        /// One step of the run's whole end (Stop): whether no verified member
        /// of its session runs any more.
        pub fn end(&self) -> bool {
            end_whole(&mut self.state())
        }

        /// Chooses `pid`, the run's leader, and everything still descending
        /// from it, in any group, and kills them; jobs whose parent already
        /// left were handed off and stay. Only while the leader is held: the
        /// members are stopped by verified PID and the table read again, at
        /// most `STOP_ROUNDS` times, so none forks past the choice; then the
        /// stopped set is killed, by verified PID. A leader
        /// already reaped left its children to launchd: nothing descends from
        /// it any more, and nothing is chosen.
        pub fn select_tree_of(&self, pid: u32) -> Option<BTreeSet<(u32, u64)>> {
            // Held through the choice: the deadline's whole end waits for it.
            let mut state = self.state();
            let Some(leader) = state.leader().ok()?.filter(|leader| leader.pid == pid) else {
                return Some(BTreeSet::new());
            };
            match leader.held() {
                Ok(true) => {}
                Ok(false) => return Some(BTreeSet::new()),
                // Not read: it may still run and parent members. Nothing is
                // chosen or signalled, and the next tick chooses again.
                Err(_) => return None,
            }
            let mut stopped = BTreeSet::new();
            for _ in 0..STOP_ROUNDS {
                let Ok(table) = table_since(leader.start) else {
                    // A table that could not be read may have missed a member:
                    // what was stopped continues, nothing is chosen, and the
                    // next tick chooses again.
                    cont(&stopped);
                    return None;
                };
                let found = descendants([(leader.pid, leader.start)], &table);
                let chosen: Vec<(u32, u64)> = found
                    .into_iter()
                    .filter(|member| !stopped.contains(member))
                    .collect();
                if chosen.is_empty() {
                    break;
                }
                for (pid, start) in chosen {
                    match signal_member(pid, start, libc::SIGSTOP, Reach::Process) {
                        Signal::Signalled => {
                            stopped.insert((pid, start));
                        }
                        Signal::Gone => {}
                        // It may still run and fork past the choice: as for
                        // a table that could not be read.
                        Signal::Unknown => {
                            cont(&stopped);
                            return None;
                        }
                    }
                }
            }
            // Only the chosen identities end, never a group a chosen member
            // leads: a job whose parent left may share that group, and it was
            // handed off.
            stopped.retain(|(pid, start)| {
                signal_member(*pid, *start, libc::SIGKILL, Reach::Process) != Signal::Gone
            });
            Some(stopped)
        }

        /// The leader may be reaped. While it is still held, the members of
        /// its session that still run are noted (jobs a restart handed off,
        /// or that a leader exiting on its own leaves), so a later whole end
        /// still finds them once the reap frees the leader's IDs. A leader
        /// that exited with nothing asked takes its own group with it first.
        /// Whether the reap may go: not while the leader or the table could
        /// not be read, so nothing is left unnoted.
        pub fn before_reap(&self, nothing_asked: bool) -> bool {
            let mut state = self.state();
            let Ok(leader) = state.leader() else {
                return false;
            };
            let Some(leader) = leader else {
                return true;
            };
            let exited = match process(leader.pid) {
                Ok(found) if found.start == leader.start && found.group == leader.pid => {
                    found.exited
                }
                // Reaped already: nothing of it is held to note from.
                Ok(_) => return true,
                Err(error) if gone(&error) => return true,
                Err(_) => return false,
            };
            let Ok(table) = table_since(leader.start) else {
                return false;
            };
            let members = session_members(leader, &table);
            state
                .members
                .extend(members.iter().map(|(pid, found)| (*pid, found.start)));
            if nothing_asked && exited {
                // SAFETY: the held leader's PID names exactly its group.
                unsafe { libc::kill(-(leader.pid as libc::pid_t), libc::SIGKILL) };
            }
            true
        }
    }

    /// The chosen members not yet confirmed gone, each signalled again
    /// (`signal_member`); one that could not be read stays.
    pub fn still_present(chosen: &BTreeSet<(u32, u64)>) -> BTreeSet<(u32, u64)> {
        chosen
            .iter()
            .filter(|(pid, start)| {
                signal_member(*pid, *start, libc::SIGKILL, Reach::Process) != Signal::Gone
            })
            .copied()
            .collect()
    }

    /// Whether `pid` is a child of this process that is not reaped yet,
    /// running or exited: then its PID names no other process. Never reaps.
    fn unreaped_child(pid: u32) -> bool {
        let pid = libc::id_t::from(pid);
        loop {
            // SAFETY: siginfo_t is plain data the kernel fills; WNOWAIT leaves
            // an exited child unreaped.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            if unsafe { libc::waitid(libc::P_PID, pid, &mut info, options) } == 0 {
                return true;
            }
            // ECHILD: no child of this process (any more).
            if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return false;
            }
        }
    }

    /// Continues what a selection that chose nothing stopped.
    fn cont(stopped: &BTreeSet<(u32, u64)>) {
        for (pid, start) in stopped {
            let _ = signal_member(*pid, *start, libc::SIGCONT, Reach::Process);
        }
    }

    /// Whether a failed read of a process says it is gone (reaped).
    fn gone(error: &io::Error) -> bool {
        error.raw_os_error() == Some(libc::ESRCH)
    }

    /// How often a selective end stops what it found and reads the table
    /// again before it kills: a member that forked between two reads is found
    /// in the next.
    const STOP_ROUNDS: usize = 3;

    impl Drop for RunGroup {
        fn drop(&mut self) {
            let mut state = self.state();
            let leader = state.leader.take().map(|leader| leader.pid);
            if let Some(pid) = leader.or(state.unread.take()) {
                forget(pid);
            }
        }
    }

    fn forget(group: u32) {
        GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&group);
    }

    /// What a member's signal reaches: the process, or the group it leads.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Reach {
        Process,
        Group,
    }

    /// The one way a run's member is signalled: `signal` reaches `pid` (or,
    /// with `Reach::Group`, the group it leads) only while it is still the
    /// process that started at `start` and has not exited, as read right
    /// before the signal. Gone once a read confirms it was reaped, exited or
    /// its PID names another process; Unknown when it could not be read or
    /// signalled. macOS has no process handle to signal through: a PID reused
    /// between the read and the signal (a full PID wrap inside it) is the
    /// stated residual risk.
    fn signal_member(pid: u32, start: u64, signal: libc::c_int, reach: Reach) -> Signal {
        let Some(target) = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 1) else {
            // Never a member: no process of a run has it.
            return Signal::Gone;
        };
        #[cfg(any(test, feature = "test-support"))]
        if fails_once(&MEMBER_READS_FAIL, pid.into()) {
            return Signal::Unknown;
        }
        match process(pid) {
            Ok(found) if found.start != start || found.exited => return Signal::Gone,
            Ok(found) if reach == Reach::Group && found.group != pid => return Signal::Gone,
            Ok(_) => {}
            Err(error) if gone(&error) => return Signal::Gone,
            Err(_) => return Signal::Unknown,
        }
        let target = match reach {
            Reach::Process => target,
            Reach::Group => -target,
        };
        // SAFETY: one process or the group it leads, read just now (pid > 1).
        if unsafe { libc::kill(target, signal) } == 0 {
            return Signal::Signalled;
        }
        match io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => Signal::Gone,
            _ => Signal::Unknown,
        }
    }

    /// Every process started since `start` that has not exited; an error
    /// when the table or a process in it could not be read, never fewer
    /// processes. One gone meanwhile, or another user's (never a run's, and
    /// beyond this program's signals), is left out.
    fn table_since(start: u64) -> io::Result<Vec<(u32, Process)>> {
        #[cfg(any(test, feature = "test-support"))]
        if fails_once(&CENSUS_FAILS, start) {
            return Err(io::Error::from_raw_os_error(libc::EMFILE));
        }
        let mut table = Vec::new();
        for pid in all_processes()?.into_iter().filter(|pid| *pid > 1) {
            match process(pid) {
                Ok(found) if found.start >= start && !found.exited => table.push((pid, found)),
                Ok(_) => {}
                Err(error) if gone(&error) || error.raw_os_error() == Some(libc::EPERM) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(table)
    }

    #[cfg(any(test, feature = "test-support"))]
    thread_local! {
        /// Set: the first read of the next leader started on this thread
        /// fails, as with a descriptor shortage.
        pub static RECORD_READ_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Member PIDs whose next reads before a signal fail, as with a
    /// descriptor shortage.
    #[cfg(any(test, feature = "test-support"))]
    pub static MEMBER_READS_FAIL: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());

    /// Leader PIDs whose next reads fail, as with a descriptor shortage.
    #[cfg(any(test, feature = "test-support"))]
    pub static LEADER_READS_FAIL: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());
    /// Leader starts whose next process table reads fail.
    #[cfg(any(test, feature = "test-support"))]
    pub static CENSUS_FAILS: Mutex<BTreeMap<u64, usize>> = Mutex::new(BTreeMap::new());

    #[cfg(any(test, feature = "test-support"))]
    fn fails_once(failing: &Mutex<BTreeMap<u64, usize>>, key: u64) -> bool {
        let mut failing = failing.lock().unwrap_or_else(PoisonError::into_inner);
        match failing.get_mut(&key).filter(|left| **left > 0) {
            Some(left) => {
                *left -= 1;
                true
            }
            None => false,
        }
    }

    /// The `seeds` still in `table` with their start, and every process of
    /// `table` whose parent chain reaches one of them.
    fn descendants(
        seeds: impl IntoIterator<Item = (u32, u64)>,
        table: &[(u32, Process)],
    ) -> BTreeSet<(u32, u64)> {
        let mut tree: BTreeMap<u32, u64> = seeds
            .into_iter()
            .filter(|(pid, start)| {
                table
                    .iter()
                    .any(|(found, process)| found == pid && process.start == *start)
            })
            .collect();
        loop {
            let before = tree.len();
            for (pid, found) in table {
                if tree.contains_key(&found.parent) {
                    tree.entry(*pid).or_insert(found.start);
                }
            }
            if tree.len() == before {
                break;
            }
        }
        tree.into_iter().collect()
    }

    /// The members of `leader`'s session in `table`.
    fn session_members(leader: Leader, table: &[(u32, Process)]) -> Vec<(u32, Process)> {
        table
            .iter()
            .filter(|(pid, _)| {
                // SAFETY: getsid only reads the process's session.
                libc::pid_t::try_from(*pid)
                    .is_ok_and(|pid| unsafe { libc::getsid(pid) } == leader.pid as libc::pid_t)
            })
            .copied()
            .collect()
    }

    /// The run's whole end (Stop, the deadline). While the leader is held:
    /// its group and the groups of its session that verified members lead,
    /// and the members are noted. Then, and after its reap, every noted
    /// member and what it started, by verified PID. Whether none was left:
    /// not while the table could not be read.
    fn end_whole(state: &mut State) -> bool {
        let Ok(leader) = state.leader() else {
            // Its leader not read yet: nothing is known to signal, and the
            // end is not over.
            return false;
        };
        let Some(leader) = leader else {
            return true;
        };
        let table = table_since(leader.start);
        let held = leader.held();
        if let Ok(true) = held {
            // SAFETY: the held leader's PID names exactly its group.
            unsafe { libc::kill(-(leader.pid as libc::pid_t), libc::SIGKILL) };
            if let Ok(table) = &table {
                let members = session_members(leader, table);
                for (pid, found) in &members {
                    if found.group == *pid && *pid != leader.pid {
                        // Its members are noted below and signalled one by one.
                        let _ = signal_member(*pid, found.start, libc::SIGKILL, Reach::Group);
                    }
                }
                state
                    .members
                    .extend(members.iter().map(|(pid, found)| (*pid, found.start)));
            }
        }
        let Ok(table) = table else {
            // It may have missed a member: the end is not over. The noted
            // members are still signalled, and those not confirmed gone stay
            // for the next step.
            state.members.retain(|pid, start| {
                signal_member(*pid, *start, libc::SIGKILL, Reach::Process) != Signal::Gone
            });
            return false;
        };
        let left = descendants(
            state.members.iter().map(|(pid, start)| (*pid, *start)),
            &table,
        );
        // A member the table found that a read right before its signal could
        // not confirm gone still runs: the end is not over.
        state.members = left
            .into_iter()
            .filter(|(pid, start)| {
                signal_member(*pid, *start, libc::SIGKILL, Reach::Process) != Signal::Gone
            })
            .collect();
        // A leader that could not be read may still hold members unnoted.
        state.members.is_empty() && held.is_ok()
    }

    /// A stop that finished in time: what a run started and nothing stopped
    /// (a start queued when the stop began) ends with the kernel.
    pub fn end_runs() {
        end_everything();
    }

    /// The stop deadline: every recorded run's whole end.
    pub fn end_everything() {
        let runs: Vec<_> = GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        for run in runs {
            end_whole(&mut run.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// The process `pid` started at `birth` while it is held and leads its
    /// group (`Leader::held`): the one witness for a run's group, which the
    /// agent process watch shares.
    pub fn held_leader(pid: u32, birth: u64) -> io::Result<Process> {
        let found = process(pid)?;
        if birth == 0 || !(Leader { pid, start: birth }).held()? {
            return Err(io::Error::other("process has no isolated owned group"));
        }
        Ok(found)
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "containment_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::macos::{
        process, GroupHandover, RunGroup, CENSUS_FAILS, LEADER_READS_FAIL, MEMBER_READS_FAIL,
        RECORD_READ_FAILS,
    };
    use crate::runtime::process_resources::{EndKind, EndPoll, Run};
    use std::io::BufRead;
    use std::process::Stdio;

    /// A run's leader, which starts one child in its group and one that
    /// calls setsid itself, and their PIDs, read once both run.
    fn leader_with_two_children(run: &Run) -> (std::process::Child, u32, u32) {
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                "sleep 301 & echo $!; /usr/bin/perl -MPOSIX -e 'POSIX::setsid(); $|=1; print \"$$\\n\"; sleep 301' & wait",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut leader = crate::process_spawn::spawn_command(command, run).unwrap();
        let mut lines = std::io::BufReader::new(leader.stdout.take().unwrap()).lines();
        let mut next = || {
            lines
                .next()
                .unwrap()
                .unwrap()
                .trim()
                .parse::<u32>()
                .unwrap()
        };
        let (member, escaped) = (next(), next());
        (leader, member, escaped)
    }

    fn running(pid: u32) -> bool {
        process(pid).is_ok_and(|found| !found.exited)
    }

    /// Ends one of this test's own children by its exact PID.
    fn end_own(pid: u32) {
        if pid > 1 && running(pid) {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
    }

    /// A run is its own session and process group: stopping it kills its
    /// leader and every member still in the group, and a child that called
    /// setsid itself while its parent is a member (it is found by parentage).
    #[test]
    fn stopping_a_run_ends_its_process_group_and_a_setsid_child_it_still_parents() {
        let run = Run::new("macos-group").unwrap();
        let (mut leader, member, escaped) = leader_with_two_children(&run);
        assert_eq!(
            process(member).unwrap().group,
            leader.id(),
            "the child is in the run's group"
        );
        assert_eq!(
            process(escaped).unwrap().group,
            escaped,
            "the setsid child leads a group of its own"
        );
        run.end();
        leader.wait().unwrap();
        // Gone, or a zombie launchd has yet to reap.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while running(member) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (survived, escaped_runs) = (running(member), running(escaped));
        end_own(member);
        end_own(escaped);
        assert!(!survived, "a member of the run's group outlived its stop");
        assert!(
            !escaped_runs,
            "a setsid child the leader still parented outlived the stop"
        );
    }

    /// A terminal's shell puts a job in a group of its own, still in the run's
    /// session: stopping the run ends it too.
    #[test]
    fn a_job_in_a_group_of_its_own_ends_with_its_run() {
        let run = Run::new("macos-job-group").unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                "/usr/bin/perl -e 'setpgrp(0, 0); $|=1; print \"$$\\n\"; sleep 301' & wait",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut leader = crate::process_spawn::spawn_command(command, &run).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(leader.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let job: u32 = line.trim().parse().unwrap();
        assert_eq!(
            process(job).unwrap().group,
            job,
            "the job leads a group of its own"
        );
        run.end();
        leader.wait().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while running(job) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let survived = running(job);
        end_own(job);
        assert!(
            !survived,
            "a job in a group of its own outlived its run's stop"
        );
    }

    /// A provider restart, polled until its record says it is over.
    fn restart(run: &Run, leader: u32) {
        use crate::runtime::process_resources::EndPoll;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while run.end_tree_of(leader) != EndPoll::Ended {
            assert!(
                std::time::Instant::now() < deadline,
                "the provider restart did not end"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn gone_within(pid: u32, within: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        while running(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        !running(pid)
    }

    /// The first PID the run's leader prints.
    fn spawn_printing(run: &Run, script: &str) -> (std::process::Child, u32) {
        let (leader, pids) = spawn_printing_lines(run, script, 1);
        (leader, pids[0])
    }

    /// The first `count` PIDs the run's leader prints.
    fn spawn_printing_lines(
        run: &Run,
        script: &str,
        count: usize,
    ) -> (std::process::Child, Vec<u32>) {
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut leader = crate::process_spawn::spawn_command(command, run).unwrap();
        let lines = std::io::BufReader::new(leader.stdout.take().unwrap()).lines();
        let pids = lines
            .take(count)
            .map(|line| line.unwrap().trim().parse().unwrap())
            .collect();
        (leader, pids)
    }

    /// Waits until `job`'s launcher left it to launchd: handed off.
    fn handed_off(job: u32) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !process(job).is_ok_and(|found| found.parent == 1) {
            assert!(
                std::time::Instant::now() < deadline,
                "the job's launcher did not leave"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// One rule on both systems: a job whose parent already left was handed
    /// off. A job in a group of its own whose launcher exited (a double fork)
    /// outlives a provider restart; the leader's reap frees its session's ID,
    /// and the run's Stop still ends the job.
    #[test]
    fn a_job_whose_launcher_left_outlives_a_provider_restart_and_ends_with_the_stop() {
        let run = Run::new("macos-handed-job").unwrap();
        let (mut leader, job) = spawn_printing(
            &run,
            "(/usr/bin/perl -e 'setpgrp(0, 0); $|=1; print \"$$\\n\"; sleep 301' &); wait; sleep 301",
        );
        handed_off(job);
        restart(&run, leader.id());
        assert!(
            run.may_reap(),
            "the restart is over: the leader may be reaped"
        );
        leader.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let kept = running(job);
        while !run.end() {}
        let survived = !gone_within(job, std::time::Duration::from_secs(2));
        end_own(job);
        assert!(
            kept,
            "a provider restart ended a job its launcher handed off"
        );
        assert!(!survived, "the run's Stop left the job running");
    }

    /// A restart ends the chosen identities, never the group a chosen member
    /// leads: a job in that group whose launcher left was handed off, so it
    /// outlives the restart, and the run's Stop ends it.
    #[test]
    fn a_job_handed_off_in_a_chosen_members_group_outlives_the_restart_and_ends_with_the_stop() {
        let run = Run::new("macos-shared-group").unwrap();
        let (mut leader, pids) = spawn_printing_lines(
            &run,
            "/usr/bin/perl -e 'setpgrp(0, 0); $|=1; print \"$$\\n\"; my $launcher = fork(); if ($launcher == 0) { if (fork() == 0) { print \"$$\\n\"; sleep 301; exit 0 } exit 0 } waitpid($launcher, 0); sleep 301' & wait",
            2,
        );
        let (helper, job) = (pids[0], pids[1]);
        assert_eq!(
            process(helper).unwrap().group,
            helper,
            "the helper leads a group of its own"
        );
        assert_eq!(
            process(job).unwrap().group,
            helper,
            "the job is in the helper's group"
        );
        handed_off(job);
        restart(&run, leader.id());
        assert!(
            run.may_reap(),
            "the restart is over: the leader may be reaped"
        );
        leader.wait().unwrap();
        let helper_gone = gone_within(helper, std::time::Duration::from_secs(2));
        std::thread::sleep(std::time::Duration::from_millis(200));
        let kept = running(job);
        while !run.end() {}
        let survived = !gone_within(job, std::time::Duration::from_secs(2));
        end_own(job);
        end_own(helper);
        assert!(helper_gone, "the chosen helper outlived the restart");
        assert!(
            kept,
            "a provider restart ended a job handed off in a chosen member's group"
        );
        assert!(!survived, "the run's Stop left the job running");
    }

    /// A foreground job the provider still parents, in a group of its own
    /// and ignoring SIGHUP, is attached: a provider restart ends it.
    #[test]
    fn a_foreground_job_that_ignores_sighup_ends_with_a_provider_restart() {
        let run = Run::new("macos-foreground-job").unwrap();
        let (mut leader, job) = spawn_printing(
            &run,
            "/usr/bin/perl -e '$SIG{HUP} = \"IGNORE\"; setpgrp(0, 0); $|=1; print \"$$\\n\"; sleep 301' & wait",
        );
        assert_eq!(
            process(job).unwrap().group,
            job,
            "the job leads a group of its own"
        );
        restart(&run, leader.id());
        leader.wait().unwrap();
        let survived = !gone_within(job, std::time::Duration::from_secs(2));
        end_own(job);
        assert!(
            !survived,
            "a foreground job the provider still ran outlived its restart"
        );
    }

    /// A leader that exits on its own takes its own group with it while it
    /// is still held: its owner asks the record before the reap.
    #[test]
    fn a_leader_that_exits_on_its_own_takes_its_group_with_it_before_its_reap() {
        let run = Run::new("macos-natural-exit").unwrap();
        let (mut leader, member) = spawn_printing(&run, "sleep 301 & echo $!; read never");
        // The leader exits; the test observes it as a zombie, as an owner
        // observes with WNOWAIT.
        unsafe { libc::kill(leader.id() as i32, libc::SIGKILL) };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !process(leader.id()).is_ok_and(|found| found.exited) {
            assert!(
                std::time::Instant::now() < deadline,
                "the leader did not exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            run.may_reap(),
            "nothing was asked: the leader may be reaped"
        );
        leader.wait().unwrap();
        let survived = !gone_within(member, std::time::Duration::from_secs(2));
        end_own(member);
        assert!(
            !survived,
            "a member of the exited leader's group outlived its reap"
        );
    }

    /// A leader reaped without the record's leave: its group's ID may name
    /// another group by now, so no end signals it by that ID.
    #[test]
    fn a_leader_reaped_behind_the_records_back_leaves_its_group_unsignalled() {
        let run = Run::new("macos-reaped-leader").unwrap();
        let (mut leader, member) = spawn_printing(&run, "sleep 301 & echo $!; read never");
        unsafe { libc::kill(leader.id() as i32, libc::SIGKILL) };
        leader.wait().unwrap();
        let _ = run.may_reap();
        let _ = run.end();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let untouched = running(member);
        end_own(member);
        assert!(
            untouched,
            "the group of a reaped leader was signalled by its ID"
        );
    }

    /// A recorded group is signalled only while its leader is the process
    /// recorded at spawn: a PID that now names a later process (another start)
    /// is never signalled.
    #[test]
    fn a_group_whose_leader_started_at_another_time_is_never_signalled() {
        let run = Run::new("macos-reused").unwrap();
        let (mut leader, member, escaped) = leader_with_two_children(&run);
        end_own(escaped);
        let start = process(leader.id()).unwrap().start;
        let reused = RunGroup::recorded(leader.id(), start + 1);
        reused.end();
        reused.select_tree_of(leader.id());
        std::thread::sleep(std::time::Duration::from_millis(200));
        let untouched = running(leader.id()) && running(member);
        run.end();
        leader.wait().unwrap();
        end_own(member);
        assert!(
            untouched,
            "a group recorded with another start was signalled"
        );
    }

    /// A leader read that fails (short of descriptors) is no confirmed exit:
    /// the restart chooses nothing and stays pending, with the leader not to
    /// be reaped, until a read chooses its members and ends them.
    #[test]
    fn a_restart_whose_leader_read_fails_stays_pending_until_a_read_chooses_its_members() {
        let run = Run::new("macos-unread-leader").unwrap();
        let (mut leader, helper) = spawn_printing(&run, "sleep 301 & echo $!; wait");
        LEADER_READS_FAIL
            .lock()
            .unwrap()
            .insert(leader.id().into(), 1);
        let unread = run.end_tree_of(leader.id());
        let reapable = run.may_reap();
        let untouched = running(leader.id()) && running(helper);
        let chosen = {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                if run.poll_end() == EndPoll::Ended {
                    break true;
                }
                if std::time::Instant::now() >= deadline {
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let helper_gone = gone_within(helper, std::time::Duration::from_secs(2));
        leader.wait().unwrap();
        end_own(helper);
        assert_eq!(
            unread,
            EndPoll::Pending,
            "a restart whose leader read failed reported the end over"
        );
        assert!(
            !reapable,
            "the leader may be reaped before its members were chosen"
        );
        assert!(untouched, "a restart whose leader read failed signalled");
        assert!(chosen, "the next read did not end the restart");
        assert!(helper_gone, "the helper the restart chose outlived it");
    }

    /// A Stop (as the stop deadline: one step) whose process table cannot be
    /// read after the leader's reap still ends the jobs noted at that reap,
    /// each by its verified identity, and stays pending.
    #[test]
    fn a_stop_whose_process_table_cannot_be_read_still_ends_the_jobs_noted_at_the_leaders_reap() {
        let run = Run::new("macos-census-fails").unwrap();
        let (mut leader, job) = spawn_printing(
            &run,
            "(/usr/bin/perl -e 'setpgrp(0, 0); $|=1; print \"$$\\n\"; sleep 301' &); wait; sleep 301",
        );
        handed_off(job);
        let start = process(leader.id()).unwrap().start;
        restart(&run, leader.id());
        assert!(
            run.may_reap(),
            "the restart is over: the leader may be reaped"
        );
        leader.wait().unwrap();
        let kept = running(job);
        CENSUS_FAILS.lock().unwrap().insert(start, 1);
        run.request_end(EndKind::Whole);
        let unread = run.poll_end();
        let ended = gone_within(job, std::time::Duration::from_secs(2));
        end_own(job);
        assert!(
            kept,
            "a provider restart ended a job its launcher handed off"
        );
        assert_eq!(
            unread,
            EndPoll::Pending,
            "a Stop whose process table could not be read reported the end over"
        );
        assert!(
            ended,
            "a Stop whose process table could not be read left a noted job running"
        );
    }

    /// A Stop after the leader's reap whose process table is read, but whose
    /// read of the one job it found fails right before the signal, is not
    /// over: the job may still run. A later step ends it.
    #[test]
    fn a_stop_whose_member_read_fails_after_a_readable_census_stays_pending_until_the_job_ends() {
        let run = Run::new("macos-member-read-fails").unwrap();
        let (mut leader, job) = spawn_printing(
            &run,
            "(/usr/bin/perl -e 'setpgrp(0, 0); $|=1; print \"$$\\n\"; sleep 301' &); wait; sleep 301",
        );
        handed_off(job);
        restart(&run, leader.id());
        assert!(
            run.may_reap(),
            "the restart is over: the leader may be reaped"
        );
        leader.wait().unwrap();
        MEMBER_READS_FAIL.lock().unwrap().insert(job.into(), 1);
        run.request_end(EndKind::Whole);
        let unread = run.poll_end();
        let kept = running(job);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut later = run.poll_end();
        while later == EndPoll::Pending && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            later = run.poll_end();
        }
        let ended = gone_within(job, std::time::Duration::from_secs(2));
        end_own(job);
        assert_eq!(
            unread,
            EndPoll::Pending,
            "a Stop whose member read failed reported the end over while the job ran"
        );
        assert!(kept, "a member that could not be read was signalled");
        assert_eq!(later, EndPoll::Ended, "a later step did not end the job");
        assert!(ended, "a later step left the job running");
    }

    /// A hot reload's handover names a leader whose start could not be read.
    /// The previous program reaped it after the handover was written, and
    /// its PID now names another process that leads its own group, no child
    /// of this one. The next program adopts the run without that leader: its
    /// whole end and its reap signal nothing.
    #[test]
    fn a_handed_over_leader_reaped_before_the_exec_never_signals_its_pids_new_owner() {
        let mut launcher = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "/usr/bin/perl -e 'setpgrp(0, 0); $|=1; print \"$$\\n\"; sleep 301' &",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(launcher.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        launcher.wait().unwrap();
        let other: u32 = line.trim().parse().unwrap();
        let leads = process(other).is_ok_and(|found| found.group == other);
        let handover: GroupHandover = serde_json::from_value(
            serde_json::json!({"leader": other, "start": null, "members": {}}),
        )
        .unwrap();
        let run = RunGroup::adopt(handover);
        let ended = run.end();
        let may_reap = run.before_reap(false);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let untouched = running(other);
        drop(run);
        end_own(other);
        assert!(leads, "the PID's new owner leads no group of its own");
        assert!(
            untouched,
            "the next program signalled the group of a handed-over PID it does not hold"
        );
        assert!(
            ended && may_reap,
            "a run whose handed-over leader is gone did not end"
        );
    }

    /// A leader whose first read fails at its start is read again on the
    /// run's next use: the run is never taken for one without processes.
    #[test]
    fn a_leader_whose_first_read_fails_is_still_ended_with_its_run() {
        let run = Run::new("macos-unrecorded").unwrap();
        RECORD_READ_FAILS.with(|fails| fails.set(true));
        let (mut leader, member) = spawn_printing(&run, "sleep 301 & echo $!; wait");
        let failed = !RECORD_READ_FAILS.with(|fails| fails.get());
        let ended = run.end();
        let member_gone = gone_within(member, std::time::Duration::from_secs(2));
        leader.wait().unwrap();
        end_own(member);
        assert!(failed, "the leader's first read did not fail");
        assert!(ended, "the run's Stop did not end");
        assert!(
            member_gone,
            "a run whose leader's first read failed left its member running"
        );
    }
}
