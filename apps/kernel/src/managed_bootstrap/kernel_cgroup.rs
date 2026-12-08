//! Row 209: place managed `chariox-kernel` launches in a sibling cgroup under
//! the delegated unit instead of sharing `supervisor/` with bootstrap.
//!
//! Managed rental units run `chariox-managed-bootstrap` with `Delegate=yes` and
//! `DelegateSubgroup=supervisor`. Because bootstrap stays alive inside
//! `<unit>/supervisor`, Linux cgroup v2's no-internal-processes rule blocks any
//! child kernel launched directly inside `supervisor/` from enabling controllers
//! on `supervisor/`, forcing `runs/` into per-process fallback without
//! `memory.swap.max = 0`.
//!
//! Enabling available controllers on `<unit>` (which holds no processes of its
//! own) and moving each spawned kernel into a fresh sibling `<unit>/kernel-*`
//! leaf lets `runtime::containment::establish()` delegate `cpu`, `memory`, and
//! `pids` into `chariox-<pid>/runs/` while keeping bootstrap isolated in
//! `<unit>/supervisor`.

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::OsStr;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    const SUPERVISOR_SUBGROUP: &str = "supervisor";
    const KERNEL_LAUNCH_PREFIX: &str = "kernel-";
    const CONTROLLERS: [&str; 3] = ["cpu", "memory", "pids"];

    static LAUNCH_SEQ: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct KernelCgroup {
        path: PathBuf,
        procs: Option<std::fs::File>,
        cleanup_on_drop: bool,
    }

    impl KernelCgroup {
        /// Prepares a fresh sibling cgroup `<unit>/kernel-<pid>-<seq>` when the
        /// supervisor runs inside a delegated `<unit>/supervisor` subgroup.
        pub(crate) fn prepare_for_spawn() -> Option<Self> {
            let membership = std::fs::read_to_string("/proc/self/cgroup").ok()?;
            match prepare_in(Path::new("/sys/fs/cgroup"), &membership) {
                Ok(cgroup) => cgroup,
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "managed_bootstrap.kernel_cgroup",
                        "managed kernel could not be placed in a sibling cgroup; continuing in supervisor cgroup",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    None
                }
            }
        }

        /// Moves the child process into this cgroup between `fork` and `exec`.
        /// The caller must keep `self` alive until `Command::spawn` returns.
        pub(crate) fn attach(&self, command: &mut Command) {
            let Some(procs) = self.procs.as_ref() else {
                return;
            };
            let fd = procs.as_raw_fd();
            // SAFETY: `libc::write` and errno inspection are async-signal-safe;
            // `procs` stays open in the parent until after `spawn()` returns and
            // is opened with `O_CLOEXEC`, so it never leaks across `exec`.
            unsafe {
                command.pre_exec(move || loop {
                    let written = libc::write(fd, b"0".as_ptr().cast(), 1);
                    if written == 1 {
                        return Ok(());
                    }
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                });
            }
        }

        /// Closes the parent's `cgroup.procs` descriptor after `spawn()` returns.
        pub(crate) fn release_procs(&mut self) {
            self.procs = None;
        }

        /// Keeps the launched cgroup directory for a child whose lifetime is not
        /// tracked by this guard; stale empty directories are pruned on the next launch.
        #[cfg(test)]
        pub(crate) fn detach_for_child(mut self) {
            self.procs = None;
            self.cleanup_on_drop = false;
        }
    }

    impl Drop for KernelCgroup {
        fn drop(&mut self) {
            self.procs = None;
            if self.cleanup_on_drop {
                remove_empty_tree(&self.path);
            }
        }
    }

    fn supervisor_unit_cgroup(cgroup_root: &Path, membership: &str) -> Option<PathBuf> {
        let relative = membership
            .lines()
            .find_map(|line| line.strip_prefix("0::"))?
            .trim()
            .trim_start_matches('/');
        if relative.is_empty() {
            return None;
        }
        let own = cgroup_root.join(relative);
        if own.file_name() != Some(OsStr::new(SUPERVISOR_SUBGROUP)) {
            return None;
        }
        let unit = own.parent()?;
        (unit != cgroup_root && unit.starts_with(cgroup_root)).then(|| unit.to_path_buf())
    }

    fn enable_unit_controllers(unit: &Path) -> io::Result<()> {
        let available = std::fs::read_to_string(unit.join("cgroup.controllers"))?;
        let enabled = std::fs::read_to_string(unit.join("cgroup.subtree_control"))?;
        for name in CONTROLLERS {
            let has = |list: &str| list.split_whitespace().any(|item| item == name);
            if has(&available) && !has(&enabled) {
                if let Err(error) =
                    std::fs::write(unit.join("cgroup.subtree_control"), format!("+{name}"))
                {
                    if name == "memory" {
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    fn prune_empty_kernel_cgroups(unit: &Path) {
        let Ok(entries) = std::fs::read_dir(unit) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_kernel_launch = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(KERNEL_LAUNCH_PREFIX));
            if is_kernel_launch && path.is_dir() {
                remove_empty_tree(&path);
            }
        }
    }

    fn remove_empty_tree(path: &Path) {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                let child = entry.path();
                if child.is_dir() {
                    remove_empty_tree(&child);
                }
            }
        }
        let _ = std::fs::remove_dir(path);
    }

    fn prepare_in(cgroup_root: &Path, membership: &str) -> io::Result<Option<KernelCgroup>> {
        let Some(unit) = supervisor_unit_cgroup(cgroup_root, membership) else {
            return Ok(None);
        };
        enable_unit_controllers(&unit)?;
        prune_empty_kernel_cgroups(&unit);
        let launch = (0..64)
            .find_map(|_| {
                let seq = LAUNCH_SEQ.fetch_add(1, Ordering::Relaxed);
                let candidate = unit.join(format!(
                    "{KERNEL_LAUNCH_PREFIX}{}-{seq}",
                    std::process::id()
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => Some(Ok(candidate)),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
                    Err(error) => Some(Err(error)),
                }
            })
            .unwrap_or_else(|| {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "exhausted launch cgroup sequence candidates",
                ))
            })?;
        match std::fs::OpenOptions::new()
            .write(true)
            .open(launch.join("cgroup.procs"))
        {
            Ok(procs) => Ok(Some(KernelCgroup {
                path: launch,
                procs: Some(procs),
                cleanup_on_drop: true,
            })),
            Err(error) => {
                let _ = std::fs::remove_dir(&launch);
                Err(error)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn supervisor_unit_cgroup_matches_only_delegated_supervisor_subgroup() {
            let root = Path::new("/sys/fs/cgroup");
            assert_eq!(
                supervisor_unit_cgroup(
                    root,
                    "1:name=systemd:/ignored\n0::/system.slice/chariox-managed-bootstrap.service/supervisor\n"
                ),
                Some(PathBuf::from(
                    "/sys/fs/cgroup/system.slice/chariox-managed-bootstrap.service"
                ))
            );
            assert_eq!(supervisor_unit_cgroup(root, "0::/supervisor\n"), None);
            assert_eq!(
                supervisor_unit_cgroup(root, "0::/system.slice/chariox-kernel.service/kernel\n"),
                None
            );
            assert_eq!(supervisor_unit_cgroup(root, "0::/\n"), None);
        }

        #[test]
        fn enable_unit_controllers_enables_missing_available_controllers() {
            let dir = crate::test_support::TestTempDir::new("row209-controllers");
            std::fs::write(
                dir.path().join("cgroup.controllers"),
                "cpuset cpu io memory pids\n",
            )
            .unwrap();
            std::fs::write(dir.path().join("cgroup.subtree_control"), "cpu\n").unwrap();
            enable_unit_controllers(dir.path()).unwrap();
            // Synthetic regular file records the last write (`+pids` after `+memory`).
            assert_eq!(
                std::fs::read_to_string(dir.path().join("cgroup.subtree_control")).unwrap(),
                "+pids"
            );
        }

        #[test]
        fn prune_empty_kernel_cgroups_removes_only_empty_kernel_launch_trees() {
            let dir = crate::test_support::TestTempDir::new("row209-prune");
            let supervisor = dir.path().join("supervisor");
            let stale_empty = dir.path().join("kernel-100-0");
            let stale_nested = stale_empty.join("chariox-101/runs");
            let active = dir.path().join("kernel-100-1");
            std::fs::create_dir_all(&supervisor).unwrap();
            std::fs::create_dir_all(&stale_nested).unwrap();
            std::fs::create_dir_all(&active).unwrap();
            std::fs::write(active.join("keep"), "busy").unwrap();

            prune_empty_kernel_cgroups(dir.path());

            assert!(supervisor.is_dir(), "supervisor/ must never be removed");
            assert!(
                !stale_empty.exists(),
                "empty stale kernel launch tree must be pruned"
            );
            assert!(
                active.is_dir(),
                "non-empty kernel launch dir must be kept untouched"
            );
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::process::Command;

    pub(crate) struct KernelCgroup;

    impl KernelCgroup {
        pub(crate) fn prepare_for_spawn() -> Option<Self> {
            None
        }

        pub(crate) fn attach(&self, _command: &mut Command) {}

        pub(crate) fn release_procs(&mut self) {}

        #[cfg(test)]
        pub(crate) fn detach_for_child(self) {}
    }
}

pub(crate) use imp::KernelCgroup;
