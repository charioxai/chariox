use super::*;

struct SpawnRefused(i32, bool);

impl portable_pty::SlavePty for SpawnRefused {
    fn spawn_command(
        &self,
        _command: CommandBuilder,
    ) -> anyhow::Result<Box<dyn Child + Send + Sync>> {
        let error = anyhow::Error::new(std::io::Error::from_raw_os_error(self.0));
        Err(if self.1 {
            error.context("dup of fd 317 failed")
        } else {
            error
        })
    }
}

#[test]
fn resource_refusals_keep_wrapped_errno_out_of_the_client() {
    let run = crate::runtime::process_resources::Run::new("spawn-failure-test").unwrap();
    for context in [false, true] {
        for errno in [libc::EMFILE, libc::ENFILE, libc::EAGAIN, libc::ENOMEM] {
            let error = crate::process_spawn::spawn_pty(
                Box::new(SpawnRefused(errno, context)),
                CommandBuilder::new("/bin/cat"),
                &run,
            )
            .unwrap_err();
            let refusal = spawn_failed("private-run", &error);
            let public = crate::transport::kernel_protocol::map_kernel_error(&refusal);
            let expected = match errno {
            libc::EMFILE | libc::ENFILE => {
                "too many open files in this kernel; close a terminal and try again"
            }
            _ => "not enough resources in this kernel to open a terminal; close a terminal and try again",
        };
            assert_eq!(public.message, expected, "errno {errno}");
            assert_eq!(
                public.code,
                match errno {
                    libc::EMFILE | libc::ENFILE => "too_many_open_files",
                    _ => "terminal_refused",
                }
            );
            assert_eq!(
                public.retryable,
                matches!(errno, libc::EMFILE | libc::ENFILE)
            );
            assert!(!public.message.contains("private-run"));
            assert!(!public.message.contains("317"));
        }
    }
    let error = std::io::Error::from_raw_os_error(libc::ENOENT);
    assert!(matches!(
        spawn_failed("missing", &error),
        DaemonError::PtySpawn { .. }
    ));
}

struct WriterRefused {
    master: Box<dyn MasterPty + Send>,
    errno: i32,
}

#[test]
fn openpty_resource_refusals_keep_formatted_errno_out_of_the_client() {
    for errno in [libc::EMFILE, libc::ENFILE, libc::EAGAIN, libc::ENOMEM] {
        // portable-pty 0.8.1 formats openpty's IO error rather than retaining it.
        let error = anyhow::anyhow!(
            "failed to openpty: {:?}",
            std::io::Error::from_raw_os_error(errno)
        );
        let refusal = spawn_failed("private-run", &*error);
        let public = crate::transport::kernel_protocol::map_kernel_error(&refusal);
        assert_eq!(
            public.code,
            match errno {
                libc::EMFILE | libc::ENFILE => "too_many_open_files",
                _ => "terminal_refused",
            }
        );
        assert!(public.message.contains("close a terminal and try again"));
        assert!(!public.message.contains("openpty"));
        assert!(!public.message.contains("private-run"));
    }
    let error = anyhow::anyhow!(
        "failed to openpty: {:?}",
        std::io::Error::from_raw_os_error(libc::ENOENT)
    );
    assert!(matches!(
        spawn_failed("missing", &*error),
        DaemonError::PtySpawn { .. }
    ));
}

impl MasterPty for WriterRefused {
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        self.master.resize(size)
    }
    fn get_size(&self) -> anyhow::Result<PtySize> {
        self.master.get_size()
    }
    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
        self.master.try_clone_reader()
    }
    fn take_writer(&self) -> anyhow::Result<Box<dyn Write + Send>> {
        Err(
            anyhow::Error::new(std::io::Error::from_raw_os_error(self.errno))
                .context("dup of fd 317 failed"),
        )
    }
    fn process_group_leader(&self) -> Option<libc::pid_t> {
        self.master.process_group_leader()
    }
    fn as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
        self.master.as_raw_fd()
    }
}

/// Every open descriptor and what it points at.
#[cfg(target_os = "linux")]
fn descriptors() -> std::collections::BTreeMap<String, String> {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            // A descriptor closed since the listing (the directory's own) has no target.
            let target = std::fs::read_link(&path).ok()?;
            Some((
                path.file_name()?.to_string_lossy().into_owned(),
                target.to_string_lossy().into_owned(),
            ))
        })
        .collect()
}

/// The descriptors `after` holds that `before` did not, except the listing's own.
#[cfg(target_os = "linux")]
fn opened_since(
    before: &std::collections::BTreeMap<String, String>,
    after: &std::collections::BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let listing = format!("/proc/{}/fd", std::process::id());
    after
        .iter()
        .filter(|(fd, target)| before.get(*fd) != Some(*target) && **target != listing)
        .map(|(fd, target)| (fd.clone(), target.clone()))
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn failed_attach_releases_descriptors_and_reaps_its_child() {
    crate::test_support::isolated_env_test!();
    // The kernel's own cgroup holds one descriptor for its life, not per attach.
    crate::runtime::containment::establish().unwrap();
    let mut manager = PtyManager::new();
    let before = descriptors();
    let mut unreaped = Vec::new();
    for (i, errno) in [libc::EMFILE, libc::ENFILE, libc::EAGAIN, libc::ENOMEM]
        .into_iter()
        .cycle()
        .take(12)
        .enumerate()
    {
        let pair = native_pty_system().openpty(PtySize::default()).unwrap();
        let child = pair
            .slave
            .spawn_command(CommandBuilder::new("/bin/cat"))
            .unwrap();
        drop(pair.slave);
        let pid = child.process_id().unwrap();
        assert!(pid > 1 && pid <= i32::MAX as u32);
        let resources = crate::runtime::process_resources::PreparedDomain::for_tests()
            .start(pid)
            .unwrap();
        let refusal = manager.attach(
            format!("failed-{i}"),
            format!("failed-{i}"),
            None,
            Box::new(WriterRefused {
                master: pair.master,
                errno,
            }),
            child,
            resources,
            None,
        );
        assert!(refusal.is_err());
        assert!(manager.processes.is_empty());
        assert!(manager.process_aliases.is_empty());
        // waitpid must say that attach already reaped the child. Reap it here
        // on the red path too, so the regression never leaves a zombie behind.
        let waited = unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), 0) };
        if waited != -1 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ECHILD) {
            unreaped.push(pid);
        }
    }
    // The process-wide sampler reads the process table every 200 ms on its own
    // thread (process_resources/sampling/proc_table.rs), and the /proc
    // descriptors it reads through are open here for as long as one read lasts.
    // A descriptor that a failed attach left behind never closes; a table read
    // closes within one sampling period, so wait for the extra ones to go.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut transient = std::collections::BTreeSet::new();
    let (after, leaked) = loop {
        let after = descriptors();
        let extra = opened_since(&before, &after);
        if extra.is_empty() || std::time::Instant::now() > deadline {
            break (after, extra);
        }
        transient.extend(extra);
        std::thread::yield_now();
    };
    eprintln!(
        "12 failed attaches: descriptors {} -> {}; held meanwhile by the sampler {transient:?}; unreaped {}",
        before.len(),
        after.len(),
        unreaped.len()
    );
    assert!(
        leaked.is_empty(),
        "failed attaches leaked descriptors: {leaked:?}"
    );
    assert!(
        unreaped.is_empty(),
        "failed attaches left children unreaped: {unreaped:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn dropping_pty_process_with_slave_held_open_closes_master_descriptor() {
    crate::test_support::isolated_env_test!();
    let before = descriptors();
    let pair = native_pty_system().openpty(PtySize::default()).unwrap();
    let master_fd = pair.master.as_raw_fd().expect("PTY master has a raw fd");
    let master_target = std::fs::read_link(format!("/proc/self/fd/{master_fd}"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    // Keep the slave descriptor open, simulating a detached background job
    // that inherited the PTY slave FD after the main shell/provider exited.
    let held_slave = pair.slave;
    let mut child = held_slave
        .spawn_command(CommandBuilder::new("/bin/true"))
        .unwrap();
    let _ = child.wait();
    let pid = child.process_id().unwrap();
    let resources = crate::runtime::process_resources::PreparedDomain::for_tests()
        .start(pid)
        .unwrap();

    let mut manager = PtyManager::new();
    manager
        .attach(
            "detached-slave-test".to_string(),
            "detached-slave-test".to_string(),
            None,
            pair.master,
            child,
            resources,
            None,
        )
        .unwrap();
    let reader_gate = Arc::clone(
        &manager
            .processes
            .get("detached-slave-test")
            .expect("attached PTY process")
            .reader_gate
            .0,
    );
    assert!(manager.remove_process("detached-slave-test").unwrap());
    drop(manager);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let leaked_ptmx = loop {
        let after = descriptors();
        let ptmx: Vec<_> = opened_since(&before, &after)
            .into_iter()
            .filter(|(_, target)| *target == master_target)
            .collect();
        if (ptmx.is_empty() && Arc::strong_count(&reader_gate) == 1)
            || std::time::Instant::now() >= deadline
        {
            break ptmx;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    drop(held_slave);
    assert_eq!(
        Arc::strong_count(&reader_gate),
        1,
        "dropping PtyProcess while a slave descriptor stayed open leaked its reader thread"
    );
    assert!(
        leaked_ptmx.is_empty(),
        "dropping PtyProcess while a slave descriptor stayed open leaked master descriptor ({master_target}): {leaked_ptmx:?}"
    );
}
