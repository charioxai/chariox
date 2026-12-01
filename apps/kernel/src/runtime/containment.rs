//! Every provider process runs inside its run's containment, so neither
//! stopping a run nor stopping the kernel needs a record of its processes.
//!
//! Linux: the kernel owns a delegated cgroup v2, `root`. Its own process lives
//! in the leaf `root/kernel` (cgroup v2 allows processes only in leaves once
//! controllers are enabled), and every run gets a cgroup under `root/runs`
//! that its children join before they exec. A child between fork and that
//! join is still in `root/kernel`. The stop deadline writes `cgroup.kill` of
//! `root` once: the kernel ends every run, every child not yet in one, and
//! itself, with no census, no new descriptor, no lock and no wait.
//!
//! macOS has no cgroups: each run is its own session and process group, and
//! the stop and the deadline kill each run's group. A descendant that calls
//! `setsid` or `setpgid` itself leaves its group and escapes them.
#[cfg(target_os = "linux")]
pub(crate) use linux::{end_everything, root, runs};
#[cfg(target_os = "linux")]
pub use linux::{end_runs, establish};
#[cfg(target_os = "macos")]
pub use macos::end_runs;
#[cfg(target_os = "macos")]
pub(crate) use macos::{end_everything, RunGroup};

/// Why a kernel without its own cgroup starts no provider, and what fixes it.
pub const REFUSAL: &str = "This kernel has no cgroup of its own to contain provider processes, so it starts none. Start it with its systemd unit (Delegate=yes), or start a hand-run kernel with: systemd-run --user --scope -p Delegate=yes <command>";

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    /// The leaf the kernel's own process lives in. A systemd unit names it with
    /// `DelegateSubgroup=kernel`; a kernel started elsewhere moves itself there,
    /// and a hot reload, which keeps the PID, finds itself there already.
    const KERNEL_LEAF: &str = "kernel";
    /// The kernel's own cgroup, made inside the one it was started in.
    const OWN_ROOT: &str = "chariox";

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
        let root = if own.file_name() == Some(KERNEL_LEAF.as_ref()) {
            own.parent()
                .ok_or_else(|| io::Error::other("the kernel's cgroup has no parent"))?
                .to_path_buf()
        } else {
            // A cgroup of its own inside the one it was started in, which may
            // also hold its launcher (a shell, a supervisor): the deadline
            // ends the kernel's, never the launcher.
            let root = own.join(OWN_ROOT);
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
    use std::collections::BTreeSet;
    use std::sync::{Mutex, PoisonError};

    /// The groups of the runs that are running, built at spawn. The lock is
    /// held only to add, drop or copy entries.
    static GROUPS: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

    /// A run's process group: its first process leads a session of its own.
    #[derive(Default)]
    pub(crate) struct RunGroup(Mutex<Option<i32>>);

    impl RunGroup {
        /// `leader` was spawned as the leader of a new session.
        pub(crate) fn record(&self, leader: u32) {
            let Ok(group) = i32::try_from(leader) else {
                return;
            };
            if group <= 1 {
                return;
            }
            GROUPS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(group);
            if let Some(previous) = self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace(group)
            {
                forget(previous);
            }
        }

        /// Kills every process still in the run's group.
        pub(crate) fn end(&self) {
            if let Some(group) = *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
                kill(group);
            }
        }
    }

    impl Drop for RunGroup {
        fn drop(&mut self) {
            if let Some(group) = self
                .0
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                forget(group);
            }
        }
    }

    fn forget(group: i32) {
        GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&group);
    }

    fn kill(group: i32) {
        if group > 1 {
            // SAFETY: a negative PID other than -1 names exactly one process group.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }

    /// A stop that finished in time: what a run started and nothing stopped
    /// (a start queued when the stop began) ends with the kernel.
    pub fn end_runs() {
        end_everything();
    }

    /// The stop deadline: kills the group of every running run.
    pub(crate) fn end_everything() {
        let groups = GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for group in groups {
            kill(group);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "containment_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use std::io::BufRead;
    use std::process::Stdio;

    /// A run is its own session and process group: stopping it kills its
    /// leader and every member still in the group.
    #[test]
    fn stopping_a_run_ends_its_process_group() {
        let run = crate::runtime::process_resources::Run::new("macos-group").unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "sleep 301 & echo $!; wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut leader = crate::process_spawn::spawn_command(command, &run).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(leader.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let member: i32 = line.trim().parse().unwrap();
        assert_eq!(unsafe { libc::getpgid(member) }, leader.id() as i32);
        run.end();
        leader.wait().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        // Gone, or a zombie launchd has yet to reap: its group is empty.
        while unsafe { libc::kill(-(leader.id() as i32), 0) } == 0
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let survived = unsafe { libc::kill(member, 0) } == 0
            && unsafe { libc::getpgid(member) } == leader.id() as i32
            && unsafe { libc::kill(-(leader.id() as i32), 0) } == 0;
        if survived {
            // Only this test's own sleeper, still in the run's group.
            unsafe { libc::kill(member, libc::SIGKILL) };
        }
        assert!(!survived, "a member of the run's group outlived its stop");
    }
}
