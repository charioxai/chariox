use super::*;
use std::time::Duration;
use wait_timeout::ChildExt;

/// A run delegated to `uid` as systemd delegates a unit's cgroup: a probe
/// started in it is a kernel with a cgroup of its own.
fn delegated_to(uid: u32) -> Run {
    let run = Run::new("process-spawn-probe").unwrap();
    if unsafe { libc::geteuid() } == 0 {
        let procs = run.procs_path();
        let cgroup = procs.parent().unwrap();
        for path in [
            cgroup.to_path_buf(),
            procs.clone(),
            cgroup.join("cgroup.kill"),
            cgroup.join("cgroup.subtree_control"),
            cgroup.join("cgroup.threads"),
        ] {
            std::os::unix::fs::chown(path, Some(uid), Some(uid)).unwrap();
        }
    }
    run
}

struct PanickingPty;

impl SlavePty for PanickingPty {
    fn spawn_command(
        &self,
        _command: CommandBuilder,
    ) -> anyhow::Result<Box<dyn portable_pty::Child + Send + Sync>> {
        panic!("synthetic PTY backend failure");
    }
}

#[test]
fn panicking_pty_does_not_disable_future_spawns() {
    const CHILD_ENV: &str = "CHARIOX_SPAWN_PANIC_REGRESSION_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        // Exercise the external PTY backend boundary, not the owner queue.
        let run = Run::new("process-spawn-test").unwrap();
        assert!(spawn_pty(
            Box::new(PanickingPty),
            CommandBuilder::new("/bin/true"),
            &run
        )
        .is_err());
        let mut child = spawn_command(Command::new("/bin/true"), &run)
            .expect("a failed PTY backend must not disable subsequent process launches");
        assert!(child.wait().unwrap().success());
        return;
    }

    // A failing baseline permanently poisons its owner; isolate it from all
    // other tests and bound even a broken reply-channel implementation.
    let mut probe = Command::new(std::env::current_exe().unwrap())
        .args([
            "panicking_pty_does_not_disable_future_spawns",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        .spawn()
        .unwrap();
    let status = probe.wait_timeout(Duration::from_secs(10)).unwrap();
    if status.is_none() {
        let _ = probe.kill();
        let _ = probe.wait();
    }
    assert!(
        status.is_some_and(|status| status.success()),
        "process spawning must remain usable after a PTY backend panic"
    );
}

#[test]
fn ordinary_user_spawns_from_a_non_dumpable_kernel() {
    use std::os::unix::process::CommandExt;
    const ENV: &str = "CHARIOX_NON_DUMPABLE_SPAWN_REGRESSION_CHILD";
    if std::env::var_os(ENV).is_some() {
        assert_ne!(unsafe { libc::geteuid() }, 0);
        // The kernel does this at startup; it makes /proc/self files root-owned.
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) }, 0);
        let output = super::command("/bin/cat")
            .arg("/proc/self/oom_score_adj")
            .output()
            .expect("an ordinary user's non-dumpable kernel must be able to spawn");
        assert!(output.status.success());
        let run = Run::new("process-spawn-test").unwrap();
        let mut child = spawn_command(Command::new("/bin/true"), &run)
            .expect("spawn_command must not depend on /proc/self write access");
        assert!(child.wait().unwrap().success());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let status = rt
            .block_on(async { super::async_command("/bin/true").status().await })
            .expect("async spawns must not depend on /proc/self write access");
        assert!(status.success());
        return;
    }
    if unsafe { libc::geteuid() } == 0 && !crate::test_support::test_binary_allows_other_execute() {
        return;
    }
    let mut probe = Command::new("/proc/self/exe");
    probe
        .args([
            "ordinary_user_spawns_from_a_non_dumpable_kernel",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(ENV, "1");
    unsafe {
        probe.pre_exec(|| {
            // Root keeps CAP_DAC_OVERRIDE and would hide the defect.
            if libc::geteuid() == 0
                && (libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(65534) != 0
                    || libc::setuid(65534) != 0)
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let kernel = delegated_to(65534);
    kernel.join(&mut probe);
    let mut child = probe.spawn().unwrap();
    let status = child.wait_timeout(Duration::from_secs(10)).unwrap();
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(
        status.is_some_and(|s| s.success()),
        "an unprivileged non-dumpable parent must still spawn children"
    );
}

#[test]
#[ignore = "privileged drill requires CAP_SYS_RESOURCE; see docs/PROCESS_RESOURCES.md"]
fn spawned_trees_are_killable_when_the_kernel_is_oom_protected() {
    check_inherited_oom_policy(-1000);
}

#[test]
fn spawned_trees_preserve_a_positive_oom_policy() {
    check_inherited_oom_policy(350);
}

fn check_inherited_oom_policy(inherited: i32) {
    use std::os::unix::process::CommandExt;
    const ENV: &str = "CHARIOX_OOM_PROTECTION_REGRESSION_CHILD";
    let expected = inherited.max(0).to_string();
    if std::env::var_os(ENV).is_some() {
        if inherited >= 0 {
            assert_ne!(unsafe { libc::geteuid() }, 0);
        }
        assert_eq!(
            std::fs::read_to_string("/proc/self/oom_score_adj")
                .unwrap()
                .trim(),
            inherited.to_string()
        );
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "cat /proc/self/oom_score_adj; /bin/sh -c 'cat /proc/self/oom_score_adj'",
        ]);
        command.stdout(std::process::Stdio::piped());
        let run = Run::new("process-spawn-test").unwrap();
        let output = spawn_command(command, &run)
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{expected}\n{expected}\n"),
            "owned trees must not inherit the kernel's OOM immunity"
        );
        let output = super::command("/bin/cat")
            .arg("/proc/self/oom_score_adj")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, format!("{expected}\n").as_bytes());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let output = rt
            .block_on(async {
                super::async_command("/bin/cat")
                    .arg("/proc/self/oom_score_adj")
                    .output()
                    .await
            })
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, format!("{expected}\n").as_bytes());
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        // The positive-policy child has dropped uid; inherited HOME may be /root.
        cmd.cwd("/");
        cmd.args([
            "-c",
            "cat /proc/self/oom_score_adj; /bin/sh -c 'cat /proc/self/oom_score_adj'",
        ]);
        let mut child = spawn_pty(pair.slave, cmd, &run).unwrap();
        let mut reader = std::io::BufReader::new(pair.master.try_clone_reader().unwrap());
        for _ in 0..2 {
            let mut line = String::new();
            std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
            assert_eq!(line.trim(), expected);
        }
        assert!(child.wait().unwrap().success());
        assert_eq!(
            std::fs::read_to_string("/proc/self/oom_score_adj")
                .unwrap()
                .trim(),
            inherited.to_string(),
            "the kernel retains its own policy"
        );
        return;
    }
    if inherited >= 0
        && unsafe { libc::geteuid() } == 0
        && !crate::test_support::test_binary_allows_other_execute()
    {
        return;
    }
    // /proc/self/exe remains executable after dropping uid even when this
    // worktree/build directory is inside a root-only home.
    let mut probe = Command::new("/proc/self/exe");
    probe
        .args([
            if inherited < 0 {
                "spawned_trees_are_killable_when_the_kernel_is_oom_protected"
            } else {
                "spawned_trees_preserve_a_positive_oom_policy"
            },
            "--nocapture",
            "--test-threads=1",
            "--include-ignored",
        ])
        .env(ENV, "1");
    let adjustment = format!("{inherited}\n");
    unsafe {
        probe.pre_exec(move || {
            let fd = libc::open(
                c"/proc/self/oom_score_adj".as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC,
            );
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let written = libc::write(fd, adjustment.as_ptr().cast(), adjustment.len());
            let error = std::io::Error::last_os_error();
            libc::close(fd);
            if written != adjustment.len() as isize {
                return Err(error);
            }
            // A privileged launcher establishes oom_score_adj_min. Drop all
            // uid/gid privilege so lowering a positive policy really is denied.
            if inherited >= 0
                && libc::geteuid() == 0
                && (libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(65534) != 0
                    || libc::setuid(65534) != 0)
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let kernel = delegated_to(65534);
    kernel.join(&mut probe);
    let mut child = probe.spawn().unwrap();
    let status = child.wait_timeout(Duration::from_secs(10)).unwrap();
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(
        status.is_some_and(|s| s.success()),
        "kernel must launch killable trees without lowering its policy"
    );
}

#[test]
fn only_an_oom_protected_kernel_lifts_the_adjustment_in_its_children() {
    assert!(lifts_adjustment("-1000\n"));
    assert!(lifts_adjustment("-1\n"));
    assert!(!lifts_adjustment("0\n"));
    assert!(!lifts_adjustment("350\n"));
    assert!(!lifts_adjustment(""));
}

/// A large kernel must not pay a page-table copy for every `ps` and `git` it starts.
#[test]
fn spawning_a_child_does_not_fork_a_large_kernel() {
    use std::os::unix::process::CommandExt;
    const ENV: &str = "CHARIOX_LARGE_KERNEL_SPAWN_CHILD";
    const SPAWNS: u32 = 20;
    if std::env::var_os(ENV).is_some() {
        // Lanes run tests under an OOM-protected kernel; this measures the unprotected case.
        if lifts_adjustment(&std::fs::read_to_string("/proc/self/oom_score_adj").unwrap()) {
            std::fs::write("/proc/self/oom_score_adj", "0\n")
                .expect("lift the test's OOM protection");
        }
        let mut resident = vec![1_u8; 512 * 1024 * 1024];
        std::hint::black_box(resident.as_mut_slice());
        let time = |mut command: Command| {
            let started = std::time::Instant::now();
            for _ in 0..SPAWNS {
                assert!(command.status().unwrap().success());
            }
            started.elapsed()
        };
        let mut forked = Command::new("/bin/true");
        // Any pre_exec hook makes the standard library fork instead of posix_spawn.
        unsafe { forked.pre_exec(|| Ok(())) };
        let forked = time(forked);
        let spawned = time(super::command("/bin/true"));
        std::hint::black_box(&resident);
        assert!(
            spawned * 2 < forked,
            "{SPAWNS} spawns took {spawned:?}, against {forked:?} when forked"
        );
        return;
    }
    // The large allocation must not starve the other tests of this process.
    let status = Command::new("/proc/self/exe")
        .args([
            "spawning_a_child_does_not_fork_a_large_kernel",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(ENV, "1")
        .status()
        .unwrap();
    assert!(status.success(), "spawns forked a large kernel");
}

/// A spawn queued behind a slow one before the stop began comes up after the
/// close: it is refused then, so nothing starts once admission has closed.
#[test]
fn a_spawn_queued_before_the_stop_never_starts_after_it() {
    const NAME: &str = "process_spawn::tests::a_spawn_queued_before_the_stop_never_starts_after_it";
    let Some(pid_file) = crate::shutdown::deadline_exit_test::pid_file() else {
        crate::shutdown::deadline_exit_test::run_to_completion(NAME);
        return;
    };
    let (entered, busy) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let slow = std::thread::spawn(move || {
        on_owner(
            Start::Spawn,
            move || {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Ok(())
            },
            |()| {},
        )
    });
    busy.recv().unwrap();
    let started = pid_file.with_extension("queued-started");
    let marker = started.clone();
    let queued = std::thread::spawn(move || {
        on_owner(
            Start::Spawn,
            move || std::fs::write(&marker, b"started"),
            |()| {},
        )
    });
    // The queued spawn is handed to the busy owner well within this.
    std::thread::sleep(Duration::from_millis(500));
    close();
    release.send(()).unwrap();
    slow.join().unwrap().unwrap();
    let refused = queued.join().unwrap();
    assert!(
        !started.exists(),
        "a spawn queued before the stop ran after the close"
    );
    assert!(refused.is_err(), "the queued spawn must be refused");
}

/// A hot reload execs the next kernel program after its stop began: the
/// stop's close still refuses every spawn, never that exec in place. A child
/// of this test closes spawns as the stop does, then execs a shell that exits
/// 42 in its own place.
#[test]
fn the_next_kernel_program_replaces_this_one_after_the_stop_closed_spawns() {
    const CHILD_ENV: &str = "CHARIOX_EXEC_AFTER_STOP_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        close();
        let run = Run::new("process-spawn-test").unwrap();
        assert!(
            spawn_command(Command::new("/bin/true"), &run).is_err(),
            "a spawn after the stop's close started"
        );
        let mut next = Command::new("/bin/sh");
        next.args(["-c", "exit 42"]);
        let error = exec_in_place(next, Vec::new(), || false);
        panic!("the next program did not replace this one: {error:?}");
    }
    // The close is for good: only a child of its own may make it.
    let mut probe = Command::new(std::env::current_exe().unwrap())
        .args([
            "the_next_kernel_program_replaces_this_one_after_the_stop_closed_spawns",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        .spawn()
        .unwrap();
    let status = probe.wait_timeout(Duration::from_secs(30)).unwrap();
    if status.is_none() {
        let _ = probe.kill();
        let _ = probe.wait();
    }
    assert_eq!(
        status.and_then(|status| status.code()),
        Some(42),
        "the stop's close refused the next kernel program's exec in place"
    );
}
