use std::io::BufRead;
use std::process::Stdio;

use crate::runtime::process_resources::PreparedDomain;
use crate::shutdown::deadline_exit_test;

/// Running, not a zombie its new parent has yet to reap.
fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
    })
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
    let ended = run.end_tree_of(leader.id());
    let freeze = std::fs::read_to_string(run.path().join("cgroup.freeze")).unwrap();
    let alive = running(leader.id());
    run.end();
    let _ = leader.wait();
    assert!(!ended, "an unfrozen tree is not reported ended");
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
