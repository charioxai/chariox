use std::io::BufRead;
use std::process::Stdio;

use crate::runtime::process_resources::{EndPoll, PreparedDomain, Run};
use crate::shutdown::deadline_exit_test;

/// Running, not a zombie its new parent has yet to reap. The name before the
/// state is bytes, not always UTF-8.
fn running(pid: u32) -> bool {
    std::fs::read(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.iter()
            .rposition(|byte| *byte == b')')
            .is_some_and(|end| !matches!(stat.get(end + 2), Some(b'Z' | b'X')))
    })
}

/// Parent PID read from `/proc/<pid>/stat`, tolerating non-UTF-8 process names.
fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    let fields = std::str::from_utf8(stat.get(end + 2..)?).ok()?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

/// Whether `pid` is `root` or still has `root` as an ancestor in `/proc`.
fn in_tree_of(root: u32, pid: u32) -> bool {
    let mut current = pid;
    for _ in 0..64 {
        if current == root {
            return true;
        }
        match parent_pid(current) {
            Some(parent) if parent > 1 && parent != current => current = parent,
            _ => return false,
        }
    }
    false
}

/// A kernel started by hand in a cgroup of its own (`systemd-run --scope -p
/// Delegate=yes`) moves into its leaf, so its runs sit beside it and cgroup
/// v2 lets the parent of both carry controllers.
#[test]
fn a_kernel_in_a_cgroup_of_its_own_moves_into_its_leaf() {
    const NAME: &str =
        "runtime::containment::tests::a_kernel_in_a_cgroup_of_its_own_moves_into_its_leaf";
    if deadline_exit_test::pid_file().is_some() {
        let own = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let root = super::root().unwrap();
        let relative = root.strip_prefix("/sys/fs/cgroup").unwrap();
        assert_eq!(
            own.trim(),
            format!("0::/{}/kernel", relative.display()),
            "the kernel is not in its leaf"
        );
        assert!(root.join("runs").is_dir());
        return;
    }
    deadline_exit_test::run_to_completion(NAME);
}

/// A hot reload keeps the PID and execs the next program, which runs no
/// destructor of the previous one: the next program takes the previous
/// program's run by its path, owns it, and its stop ends all it holds,
/// a helper in another session included.
#[test]
fn the_next_program_of_a_hot_reload_owns_and_ends_the_previous_programs_run() {
    let previous = PreparedDomain::new("reload-owner").unwrap();
    let run = previous.run().unwrap();
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            "python3 -c 'import os, time; os.setsid(); print(os.getpid(), flush=True); time.sleep(301)'",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut leader = crate::process_spawn::spawn_command(command, &run).unwrap();
    let mut line = String::new();
    std::io::BufReader::new(leader.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let helper: u32 = line.trim().parse().unwrap();
    let path = run.procs_path().parent().unwrap().to_path_buf();
    // The exec ends the previous program's hold on the run without a destructor.
    std::mem::forget((previous, run));
    let next = PreparedDomain::adopted("reload-owner", Some(&path)).unwrap();
    let ended = next
        .run()
        .expect("the next program owns the previous program's run")
        .end();
    leader.wait().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while running(helper) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let survived = running(helper);
    if survived {
        // Only this test's own helper, still running a moment ago.
        unsafe { libc::kill(helper as i32, libc::SIGKILL) };
    }
    assert!(ended, "the adopted run still holds processes");
    assert!(!survived, "the previous program's helper outlived the stop");
}

/// Ending a provider's tree reads the run's members while it is frozen, so
/// no PID read can go to another process before its signal. When the freeze
/// does not complete, nothing is signalled by PID, and the freeze request is
/// withdrawn, so the jobs the run keeps go on running.
#[test]
fn a_tree_whose_run_does_not_freeze_is_not_signalled_and_not_left_frozen() {
    let prepared = PreparedDomain::new("unfrozen-tree").unwrap();
    let run = prepared.run().unwrap();
    let mut command = std::process::Command::new("/bin/sleep");
    command
        .arg("302")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut leader = crate::process_spawn::spawn_command(command, &run).unwrap();
    run.never_frozen_for_test();
    let ended = run.end_tree_of(leader.id()) == EndPoll::Ended;
    let freeze = std::fs::read_to_string(run.path().join("cgroup.freeze")).unwrap();
    let alive = running(leader.id());
    let may_reap = run.may_reap();
    run.end();
    let _ = leader.wait();
    assert!(!ended, "an unfrozen tree is not reported ended");
    assert!(
        !may_reap,
        "a leader nothing was chosen for may not be reaped"
    );
    assert!(
        alive,
        "nothing is signalled by PID while the run is not frozen"
    );
    assert_eq!(
        freeze.trim(),
        "0",
        "the freeze request must not stay behind"
    );
}

/// Two kernels started in one cgroup named `kernel` (a systemd unit's
/// `DelegateSubgroup=kernel`, or a leaf two launchers share) each make a
/// cgroup of their own inside it: neither takes the cgroup it was started
/// in, whose `cgroup.kill` would end the other kernel and its launcher.
#[test]
fn kernels_started_in_one_cgroup_each_take_a_cgroup_of_their_own_inside_it() {
    const NAME: &str = "runtime::containment::tests::kernels_started_in_one_cgroup_each_take_a_cgroup_of_their_own_inside_it";
    if deadline_exit_test::pid_file().is_some() {
        eprintln!("ROOT={}", super::root().unwrap().display());
        return;
    }
    let run = crate::runtime::process_resources::Run::new("shared-start").unwrap();
    let start = run.procs_path().parent().unwrap().join("kernel");
    std::fs::create_dir(&start).unwrap();
    let root_of_a_kernel = || {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;
        let procs = std::fs::OpenOptions::new()
            .write(true)
            .open(start.join("cgroup.procs"))
            .unwrap();
        let fd = procs.as_raw_fd();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", NAME, "--nocapture"])
            .env("CHARIOX_DEADLINE_EXIT_PID_FILE", start.join("unused"))
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // SAFETY: one write on a descriptor the parent keeps open.
        unsafe {
            command.pre_exec(move || {
                if libc::write(fd, b"0".as_ptr().cast(), 1) == 1 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            })
        };
        let output = command.output().unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{diagnostic}");
        diagnostic
            .lines()
            .find_map(|line| line.strip_prefix("ROOT="))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| panic!("no root: {diagnostic}"))
    };
    let (first, second) = (root_of_a_kernel(), root_of_a_kernel());
    // Both kernels exited: their empty cgroups go, deepest first.
    for root in [&first, &second] {
        for leaf in [root.join("runs"), root.join("kernel"), root.clone()] {
            let _ = std::fs::remove_dir(leaf);
        }
    }
    let _ = std::fs::remove_dir(&start);
    for root in [&first, &second] {
        assert_eq!(
            root.parent(),
            Some(start.as_path()),
            "a kernel took the cgroup it was started in, or one beside it"
        );
    }
    assert_ne!(first, second, "two kernels share one cgroup");
}

/// A run's leader with a helper it still parents and a job it detached (its
/// launching subshell already left), and their PIDs.
fn leader_with_helper_and_job(run: &Run) -> (std::process::Child, u32, u32) {
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            "sleep 303 & echo $!; (sleep 304 & echo $!); echo ready; wait",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut leader = crate::process_spawn::spawn_command(command, run).unwrap();
    let mut lines = std::io::BufReader::new(leader.stdout.take().unwrap()).lines();
    let mut next_pid = || {
        lines
            .next()
            .unwrap()
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap()
    };
    let (helper, job) = (next_pid(), next_pid());
    assert_eq!(lines.next().unwrap().unwrap().trim(), "ready");
    assert!(
        until(std::time::Duration::from_secs(2), || {
            !in_tree_of(leader.id(), job)
        }),
        "the detached job stayed in the leader's tree"
    );
    (leader, helper, job)
}

fn until(within: std::time::Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + within;
    while !done() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    true
}

/// A provider restart chooses the leader's tree once, under the freeze. A
/// helper still there after its kill (asleep where no signal is taken) keeps
/// the end pending after the leader is reaped, and the retry waits for and
/// signals exactly the chosen members, never a tree rebuilt from the leader's
/// PID. The detached job stays.
#[test]
fn a_chosen_helper_that_outlives_its_kill_keeps_the_end_pending_after_the_leader_is_reaped() {
    let run = Run::new("selection-retry").unwrap();
    let (mut leader, helper, job) = leader_with_helper_and_job(&run);
    Run::withhold_kill_for_test(helper, true);
    let first = run.end_tree_of(leader.id());
    let leader_gone = until(std::time::Duration::from_secs(2), || {
        leader.try_wait().unwrap().is_some()
    });
    let may_reap = run.may_reap();
    let retried = run.poll_end();
    let helper_ran = running(helper);
    Run::withhold_kill_for_test(helper, false);
    let ended = until(std::time::Duration::from_secs(2), || {
        run.poll_end() == EndPoll::Ended
    });
    let helper_gone = until(std::time::Duration::from_secs(2), || !running(helper));
    let job_kept = running(job);
    run.end();
    let job_gone = until(std::time::Duration::from_secs(2), || !running(job));
    assert_eq!(first, EndPoll::Pending, "a helper still runs");
    assert!(leader_gone, "the leader was not ended");
    assert!(
        may_reap,
        "the chosen members are recorded: the leader may be reaped"
    );
    assert_eq!(
        retried,
        EndPoll::Pending,
        "the retry reported the end over while a chosen helper still ran"
    );
    assert!(
        helper_ran,
        "the withheld helper stands in for one still running"
    );
    assert!(ended, "the retry did not end the chosen helper");
    assert!(helper_gone, "the chosen helper outlived the end");
    assert!(
        job_kept,
        "a provider restart ended a job its parent detached"
    );
    assert!(job_gone, "the run's Stop left the job running");
}

/// A member read that fails (short of descriptors) never counts as gone. A
/// selection whose read fails chooses and signals nothing and leaves the run
/// thawed; a retry whose read fails keeps the chosen helper. The end is over
/// only once a read confirms the chosen helper is gone.
#[test]
fn a_failed_member_read_never_reports_the_end_over_while_a_chosen_helper_runs() {
    let run = Run::new("unreadable-members").unwrap();
    let (mut leader, helper, job) = leader_with_helper_and_job(&run);
    Run::withhold_kill_for_test(helper, true);
    run.reads_fail_for_test(1);
    let unread = run.end_tree_of(leader.id());
    let thawed = std::fs::read_to_string(run.path().join("cgroup.freeze"))
        .is_ok_and(|freeze| freeze.trim() == "0");
    let untouched = running(leader.id()) && running(helper);
    let chosen = run.poll_end();
    let leader_gone = until(std::time::Duration::from_secs(2), || {
        leader.try_wait().unwrap().is_some()
    });
    run.reads_fail_for_test(1);
    let retried_unread = run.poll_end();
    let helper_ran = running(helper);
    Run::withhold_kill_for_test(helper, false);
    let ended = until(std::time::Duration::from_secs(2), || {
        run.poll_end() == EndPoll::Ended
    });
    let helper_gone = until(std::time::Duration::from_secs(2), || !running(helper));
    let job_kept = running(job);
    run.end();
    assert_eq!(
        unread,
        EndPoll::Pending,
        "a selection whose member read failed reported the end over"
    );
    assert!(thawed, "a failed selection left the run frozen");
    assert!(untouched, "a failed selection signalled a member");
    assert_eq!(chosen, EndPoll::Pending, "the chosen helper still runs");
    assert!(leader_gone, "the leader was not ended");
    assert_eq!(
        retried_unread,
        EndPoll::Pending,
        "a retry whose member read failed reported the end over while a chosen helper ran"
    );
    assert!(
        helper_ran,
        "the withheld helper stands in for one still running"
    );
    assert!(ended, "the retry did not end the chosen helper");
    assert!(helper_gone, "the chosen helper outlived the end");
    assert!(
        job_kept,
        "a provider restart ended a job its parent detached"
    );
}

/// A retry whose read of the run's members fails still signals each chosen
/// member a read of its own just verified (the process chosen, by its start),
/// and keeps the end pending.
#[test]
fn a_retry_whose_member_list_cannot_be_read_still_signals_the_chosen_helper_it_verifies() {
    let run = Run::new("unreadable-retry-signals").unwrap();
    let (mut leader, helper, job) = leader_with_helper_and_job(&run);
    Run::withhold_kill_for_test(helper, true);
    let first = run.end_tree_of(leader.id());
    let leader_gone = until(std::time::Duration::from_secs(2), || {
        leader.try_wait().unwrap().is_some()
    });
    Run::withhold_kill_for_test(helper, false);
    run.reads_fail_for_test(1);
    let retried = run.poll_end();
    let helper_gone = until(std::time::Duration::from_secs(2), || !running(helper));
    let job_kept = running(job);
    run.end();
    assert_eq!(first, EndPoll::Pending, "a helper still runs");
    assert!(leader_gone, "the leader was not ended");
    assert_eq!(
        retried,
        EndPoll::Pending,
        "a retry whose member read failed reported the end over"
    );
    assert!(
        helper_gone,
        "a retry whose member read failed left a chosen helper it verified unsignalled"
    );
    assert!(
        job_kept,
        "a provider restart ended a job its parent detached"
    );
}

/// A process at exactly `pid` (clone3 with `set_tid`, as root), running
/// `sleep`: the process that gets a chosen member's PID after the member's
/// check.
fn spawn_at(pid: u32) -> std::io::Result<u32> {
    /// The kernel's `struct clone_args` up to `cgroup` (version 2).
    #[repr(C)]
    #[derive(Default)]
    struct CloneArgs {
        flags: u64,
        pidfd: u64,
        child_tid: u64,
        parent_tid: u64,
        exit_signal: u64,
        stack: u64,
        stack_size: u64,
        tls: u64,
        set_tid: u64,
        set_tid_size: u64,
        cgroup: u64,
    }
    let program = std::ffi::CString::new("/bin/sleep").unwrap();
    let seconds = std::ffi::CString::new("306").unwrap();
    let argv = [program.as_ptr(), seconds.as_ptr(), std::ptr::null()];
    let tid = [pid as libc::pid_t];
    let args = CloneArgs {
        exit_signal: libc::SIGCHLD as u64,
        set_tid: tid.as_ptr() as u64,
        set_tid_size: 1,
        ..CloneArgs::default()
    };
    // SAFETY: a fork-like clone (no shared memory or stack); the child only
    // execs or exits, with arguments prepared before it.
    let made = unsafe {
        libc::syscall(
            libc::SYS_clone3,
            std::ptr::addr_of!(args),
            std::mem::size_of::<CloneArgs>(),
        )
    };
    if made == 0 {
        unsafe {
            libc::execv(program.as_ptr(), argv.as_ptr());
            libc::_exit(127);
        }
    }
    if made < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(made as u32)
}

/// A chosen member exits and is reaped between its check and the retry's
/// signal; with `reuse`, another process then gets its PID (clone3 with
/// `set_tid`). Returns the first end, the retry, and whether the process at
/// the member's PID still runs; none when clone3 may not choose the PID
/// (it needs CAP_CHECKPOINT_RESTORE or CAP_SYS_ADMIN, which an ordinary
/// user with cgroup delegation lacks).
// The member is reaped by hand inside the hook, before its PID is reused.
#[allow(clippy::zombie_processes)]
fn retry_once_the_member_left(name: &str, reuse: bool) -> Option<(EndPoll, EndPoll, bool)> {
    let run = Run::new(name).unwrap();
    let mut command = std::process::Command::new("/bin/sleep");
    command
        .arg("305")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let leader = crate::process_spawn::spawn_command(command, &run).unwrap();
    let pid = leader.id();
    Run::withhold_kill_for_test(pid, true);
    let first = run.end_tree_of(pid);
    let other = std::rc::Rc::new(std::cell::RefCell::new(None));
    let made = other.clone();
    Run::after_member_check_for_test(Some(Box::new(move |checked| {
        if checked != pid || made.borrow().is_some() {
            return;
        }
        // The member exits and is reaped by the test, its parent.
        // SAFETY: the test's own unreaped child.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
            libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), 0);
        }
        Run::withhold_kill_for_test(pid, false);
        *made.borrow_mut() = Some(if reuse { spawn_at(pid) } else { Ok(0) });
    })));
    let retried = run.poll_end();
    Run::after_member_check_for_test(None);
    let spared = running(pid);
    let other = other.borrow_mut().take();
    if let Some(Ok(other)) = other.as_ref().filter(|_| reuse) {
        // SAFETY: the test's own child, at the PID clone3 gave it.
        unsafe {
            libc::kill(*other as libc::pid_t, libc::SIGKILL);
            libc::waitpid(*other as libc::pid_t, std::ptr::null_mut(), 0);
        }
    }
    match other {
        Some(Err(error)) if error.raw_os_error() == Some(libc::EPERM) => return None,
        Some(Ok(other)) if reuse => assert_eq!(other, pid, "clone3 gave another PID"),
        Some(Ok(_)) => {}
        failed => panic!("the member's check never ran or clone3 failed: {failed:?}"),
    }
    Some((first, retried, spared))
}

/// A retry whose chosen member exited and was reaped after its check
/// signals nothing and counts it gone: the case every runner can make.
#[test]
fn a_retry_counts_a_chosen_member_reaped_after_its_check_gone() {
    let (first, retried, _) =
        retry_once_the_member_left("member-reaped", false).expect("no PID is chosen without reuse");
    assert_eq!(first, EndPoll::Pending, "the withheld member stayed chosen");
    assert_eq!(
        retried,
        EndPoll::Ended,
        "a chosen member reaped after its check kept the end pending"
    );
}

/// A retry signals a chosen member through the process it pinned before the
/// member's check: when the member exits and another process gets its PID
/// between the check and the signal, that process is never signalled, and
/// the member counts as gone. Runs only where clone3 may choose the PID.
#[test]
fn a_retry_never_signals_a_process_that_got_a_chosen_members_pid_after_its_check() {
    let Some((first, retried, spared)) = retry_once_the_member_left("member-pid-reused", true)
    else {
        eprintln!(
            "skipped: clone3 may not choose a PID here (needs CAP_CHECKPOINT_RESTORE or \
             CAP_SYS_ADMIN); a_retry_counts_a_chosen_member_reaped_after_its_check_gone \
             covers the retry without PID reuse"
        );
        return;
    };
    assert_eq!(first, EndPoll::Pending, "the withheld member stayed chosen");
    assert!(
        spared,
        "the retry signalled the process that got its chosen member's PID"
    );
    assert_eq!(
        retried,
        EndPoll::Ended,
        "a chosen member whose PID names another process kept the end pending"
    );
}

/// A retry whose chosen member cannot be pinned (short of descriptors)
/// keeps it chosen, unsignalled, and the end pending; the next retry ends it.
#[test]
fn a_retry_whose_chosen_member_cannot_be_pinned_keeps_the_end_pending() {
    let run = Run::new("member-unpinned").unwrap();
    let (mut leader, helper, job) = leader_with_helper_and_job(&run);
    Run::withhold_kill_for_test(helper, true);
    let first = run.end_tree_of(leader.id());
    let leader_gone = until(std::time::Duration::from_secs(2), || {
        leader.try_wait().unwrap().is_some()
    });
    Run::withhold_kill_for_test(helper, false);
    Run::pins_fail_for_test(helper, 1);
    let retried = run.poll_end();
    let helper_ran = running(helper);
    let ended = until(std::time::Duration::from_secs(2), || {
        run.poll_end() == EndPoll::Ended
    });
    let job_kept = running(job);
    run.end();
    assert_eq!(first, EndPoll::Pending, "a helper still runs");
    assert!(leader_gone, "the leader was not ended");
    assert_eq!(
        retried,
        EndPoll::Pending,
        "a retry that could not pin a chosen member reported the end over"
    );
    assert!(
        helper_ran,
        "a member that could not be pinned was signalled"
    );
    assert!(ended, "the next retry did not end the chosen helper");
    assert!(
        job_kept,
        "a provider restart ended a job its parent detached"
    );
}

/// A process's name is bytes it chose, not always UTF-8. A provider restart
/// still chooses a leader and helper with such names and keeps a detached
/// job with one; the run's Stop ends the job.
#[test]
fn a_restart_chooses_and_keeps_members_whose_names_are_not_utf8() {
    let run = Run::new("names-not-utf8").unwrap();
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"printf 'p\377' > /proc/$$/comm; sh -c 'printf "h\377" > /proc/$$/comm; sleep 303; :' & echo $!; (sh -c 'printf "j\377" > /proc/$$/comm; sleep 304; :' & echo $!); echo ready; wait"#,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut leader = crate::process_spawn::spawn_command(command, &run).unwrap();
    let mut lines = std::io::BufReader::new(leader.stdout.take().unwrap()).lines();
    let mut next_pid = || {
        lines
            .next()
            .unwrap()
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap()
    };
    let (helper, job) = (next_pid(), next_pid());
    assert_eq!(lines.next().unwrap().unwrap().trim(), "ready");
    assert!(
        until(std::time::Duration::from_secs(2), || {
            !in_tree_of(leader.id(), job)
        }),
        "the detached job stayed in the leader's tree"
    );
    let not_utf8 = |pid: u32| {
        std::fs::read(format!("/proc/{pid}/comm"))
            .is_ok_and(|name| std::str::from_utf8(&name).is_err())
    };
    let named = until(std::time::Duration::from_secs(5), || {
        [leader.id(), helper, job].into_iter().all(not_utf8)
    });
    let ended = until(std::time::Duration::from_secs(3), || {
        run.end_tree_of(leader.id()) == EndPoll::Ended
    });
    let leader_gone = until(std::time::Duration::from_secs(2), || {
        leader.try_wait().unwrap().is_some()
    });
    let helper_gone = until(std::time::Duration::from_secs(2), || !running(helper));
    let job_kept = running(job);
    run.end();
    let job_gone = until(std::time::Duration::from_secs(2), || !running(job));
    assert!(named, "the processes did not take their names");
    assert!(
        ended,
        "a restart whose members' names are not UTF-8 never chose them"
    );
    assert!(leader_gone, "the leader was not ended");
    assert!(helper_gone, "the chosen helper outlived the restart");
    assert!(
        job_kept,
        "a provider restart ended a job its parent detached"
    );
    assert!(job_gone, "the run's Stop left the job running");
}

/// Dropping a run's last hold kills what still runs there and never waits
/// for it: a member that stays (asleep where no signal is taken) holds no
/// caller. Its cgroup goes once it is empty, at a later run's start.
#[test]
fn dropping_a_run_never_waits_for_its_members() {
    let run = Run::new("drop-no-wait").unwrap();
    let path = run.path().to_path_buf();
    let mut command = std::process::Command::new("/bin/sleep");
    command
        .arg("305")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut member = crate::process_spawn::spawn_command(command, &run).unwrap();
    Run::withhold_kill_for_test(member.id(), true);
    let started = std::time::Instant::now();
    drop(run);
    let took = started.elapsed();
    Run::withhold_kill_for_test(member.id(), false);
    let _ = member.kill();
    let _ = member.wait();
    let emptied = until(std::time::Duration::from_secs(2), || {
        !crate::runtime::process_resources::OtherKernelRun::populated_at(&path)
    });
    drop(Run::new("drop-no-wait").unwrap());
    let removed = !path.exists();
    assert!(
        took < std::time::Duration::from_millis(200),
        "dropping a run waited {took:?} for a member that stayed"
    );
    assert!(emptied, "the member did not end");
    assert!(removed, "the emptied cgroup was not removed later");
}
