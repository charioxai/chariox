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
