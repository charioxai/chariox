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
//! macOS has no cgroups: each run is its own session and process group, and
//! the stop and the deadline kill each run's group and the other groups of its
//! session (a terminal's jobs). A descendant that calls `setsid` itself leaves
//! the session and escapes them.
#[cfg(target_os = "linux")]
pub(crate) use linux::{end_everything, root, runs};
#[cfg(target_os = "linux")]
pub use linux::{end_runs, establish};
#[cfg(target_os = "macos")]
pub use macos::end_runs;
#[cfg(target_os = "macos")]
pub(crate) use macos::{all_processes, end_everything, group_members, process, Process, RunGroup};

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
    pub(crate) fn root() -> io::Result<&'static Path> {
        Ok(&established()?.path)
    }

    /// Where the runs' cgroups live.
    pub(crate) fn runs() -> io::Result<PathBuf> {
        Ok(established()?.path.join("runs"))
    }

    /// The stop deadline: one write on a descriptor opened at start ends every
    /// run, every child not yet in one and this process. Nothing here can
    /// block, allocate or need a descriptor.
    pub(crate) fn end_everything() {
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
    use std::collections::BTreeMap;
    use std::io;
    use std::sync::{Mutex, PoisonError};

    /// The groups of the runs that are running, each with its leader's start,
    /// built at spawn. The lock is held only to add, drop or copy entries.
    static GROUPS: Mutex<BTreeMap<u32, u64>> = Mutex::new(BTreeMap::new());

    /// What macOS reports of one process, a zombie included.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Process {
        pub(crate) group: u32,
        pub(crate) parent: u32,
        /// The raw wait status a zombie holds until its parent reaps it.
        pub(crate) exit_status: Option<i32>,
        /// Microseconds since the epoch: with the PID it tells this process
        /// from a later one that got the same PID.
        pub(crate) start: u64,
        pub(crate) exited: bool,
    }

    /// `pid`'s group and start; ESRCH once it is reaped.
    pub(crate) fn process(pid: u32) -> io::Result<Process> {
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
            exit_status: exited.then_some(info.pbi_xstatus as i32),
            start: info
                .pbi_start_tvsec
                .saturating_mul(1_000_000)
                .saturating_add(info.pbi_start_tvusec),
            exited,
        })
    }

    /// The PIDs in process group `group`, zombies included.
    pub(crate) fn group_members(group: u32) -> io::Result<Vec<u32>> {
        // sys/proc_info.h
        const PROC_PGRP_ONLY: u32 = 2;
        list(PROC_PGRP_ONLY, group)
    }

    /// The PIDs of every process.
    pub(crate) fn all_processes() -> io::Result<Vec<u32>> {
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

    /// A run's process group: its first process leads a session of its own,
    /// recorded with its start so a later process with its PID is never taken
    /// for it.
    #[derive(Default)]
    pub(crate) struct RunGroup(Mutex<Option<(u32, u64)>>);

    impl RunGroup {
        /// `leader` was spawned as the leader of a new session; the caller
        /// still holds it unreaped, so this reads the process it started.
        pub(crate) fn record(&self, leader: u32) {
            let Ok(found) = process(leader) else {
                return;
            };
            if found.group != leader {
                return;
            }
            GROUPS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(leader, found.start);
            if let Some((previous, _)) = self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace((leader, found.start))
            {
                if previous != leader {
                    forget(previous);
                }
            }
        }

        /// A run whose leader was recorded with `start`.
        #[cfg(test)]
        pub(crate) fn recorded(leader: u32, start: u64) -> Self {
            Self(Mutex::new(Some((leader, start))))
        }

        /// Kills every process still in the run's group and the other groups
        /// of its session.
        pub(crate) fn end(&self) {
            if let Some((group, start)) = *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
                kill(group, start);
            }
        }

        /// Kills the run's group when `leader` leads it, and only that group:
        /// a provider restart is not the run's end, and a job a terminal handed
        /// to the agent keeps its group of its own in the session.
        pub(crate) fn end_tree_of(&self, leader: u32) {
            if let Some((group, start)) = *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
                if group == leader {
                    kill_group(group, start);
                }
            }
        }
    }

    impl Drop for RunGroup {
        fn drop(&mut self) {
            if let Some((group, _)) = self
                .0
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                forget(group);
            }
        }
    }

    fn forget(group: u32) {
        GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&group);
    }

    /// Whether `group` is still the run's group whose leader started at
    /// `start`. While the leader runs (or waits unreaped) its PID is that
    /// process's, so a start that differs means the PID was reused and the run's
    /// group is gone. Once the leader is reaped, members it left keep the group
    /// ID, and macOS gives no new process a PID that names a living group; the
    /// members must all have started after the leader. Only a group ID reused
    /// after a full PID wrap, whose new leader has also exited, would pass.
    fn still_the_run(group: u32, start: u64) -> bool {
        match process(group) {
            Ok(leader) => leader.start == start && leader.group == group,
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => group_members(group)
                .is_ok_and(|members| {
                    members
                        .iter()
                        .all(|pid| process(*pid).is_ok_and(|member| member.start >= start))
                }),
            Err(_) => false,
        }
    }

    /// The run's end (Stop, the deadline): its group and the other groups of
    /// its session.
    fn kill(group: u32, start: u64) {
        let Ok(target) = libc::pid_t::try_from(group) else {
            return;
        };
        if target > 1 && still_the_run(group, start) {
            let jobs = session_jobs(target, start);
            // SAFETY: a negative PID other than -1 names exactly one process group.
            unsafe { libc::kill(-target, libc::SIGKILL) };
            for job in jobs {
                // SAFETY: as above; each is a group > 1 of the run's session.
                unsafe { libc::kill(-job, libc::SIGKILL) };
            }
        }
    }

    /// The run's own group only.
    fn kill_group(group: u32, start: u64) {
        let Ok(target) = libc::pid_t::try_from(group) else {
            return;
        };
        if target > 1 && still_the_run(group, start) {
            // SAFETY: a negative PID other than -1 names exactly one process group.
            unsafe { libc::kill(-target, libc::SIGKILL) };
        }
    }

    /// The other groups of the session `leader` leads, which it started at
    /// `start`: a terminal's shell puts each job in a group of its own, still
    /// in the run's session. Only processes started after the leader count.
    fn session_jobs(leader: libc::pid_t, start: u64) -> std::collections::BTreeSet<libc::pid_t> {
        all_processes()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|pid| {
                let pid = libc::pid_t::try_from(pid).ok()?;
                // SAFETY: getsid only reads the process's session.
                if unsafe { libc::getsid(pid) } != leader {
                    return None;
                }
                let found = process(u32::try_from(pid).ok()?).ok()?;
                let group = libc::pid_t::try_from(found.group).ok()?;
                (found.start >= start && group > 1 && group != leader).then_some(group)
            })
            .collect()
    }

    /// A stop that finished in time: what a run started and nothing stopped
    /// (a start queued when the stop began) ends with the kernel.
    pub fn end_runs() {
        end_everything();
    }

    /// The stop deadline: kills the groups of every running run.
    pub(crate) fn end_everything() {
        let groups = GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for (group, start) in groups {
            kill(group, start);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "containment_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::macos::{process, RunGroup};
    use crate::runtime::process_resources::Run;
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
    /// leader and every member still in the group. A child that calls setsid
    /// itself leaves the group and outlives the stop: the stated macOS limit.
    #[test]
    fn stopping_a_run_ends_its_process_group_and_a_setsid_child_escapes() {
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
            escaped_runs,
            "a setsid child leaves the group: the stop does not reach it"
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

    /// A provider restart ends only its leader's group: a job in a group of
    /// its own in the session (one a terminal handed to the agent) runs on,
    /// and the run's Stop ends it.
    #[test]
    fn a_job_in_a_group_of_its_own_outlives_a_provider_restart_and_ends_with_the_stop() {
        let run = Run::new("macos-handed-job").unwrap();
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
        run.end_tree_of(leader.id());
        leader.wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let kept = running(job);
        run.end();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while running(job) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let survived = running(job);
        end_own(job);
        assert!(kept, "a provider restart ended a job in a group of its own");
        assert!(!survived, "the run's stop left the job running");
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
        reused.end_tree_of(leader.id());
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
}
