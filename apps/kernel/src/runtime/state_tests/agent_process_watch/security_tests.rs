use super::*;

#[test]
fn security_f11_inherited_marker_does_not_authorize_an_unrelated_child() {
    use super::super::agent_process_group::reap_orphans;
    let wake = format!("security-unrelated-{:032x}", rand::random::<u128>());
    // An unrelated server starts a new session with an inherited marker.
    // Its live parent is this test, not the watched session or PID 1.
    let mut child = spawn(
        &wake,
        &["sleep".into(), "30".into()],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let stopped = reap_orphans(&BTreeMap::from([(wake, 0)])).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let survived = child.try_wait().unwrap().is_none();
    if survived {
        assert!(child.id() > 1);
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert!(
        stopped.is_empty() && survived,
        "a marker alone must not authorize killing a live unrelated server's child"
    );
}

#[test]
fn security_f11_failed_ownership_has_a_bounded_lost_outcome() {
    let wake = format!("security-unsettled-{:032x}", rand::random::<u128>());
    let child = spawn(
        &wake,
        &["sleep".into(), "30".into()],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let mut owned = OwnedChild::new(child, &wake).unwrap();
    owned.birth += 1;
    let mut last = String::new();
    for _ in 0..60 {
        if let Err(error) = owned.poll() {
            last = error.to_string();
        }
    }
    // Its whole run: with only the leader killed this early, the inner half
    // of a sandbox that is still starting stays behind for good.
    assert!(crate::runtime::process_health::terminate_process_tree(
        owned.child.id()
    ));
    owned.child.wait().unwrap();
    assert!(
        last.contains("process_lost"),
        "supervision must leave endless retry after a bound: {last}"
    );
}

#[test]
fn security_f11_signal_failure_does_not_skip_later_members() {
    crate::test_support::isolated_env_test!();
    use std::os::fd::AsRawFd;
    let wake = format!("security-signal-{:032x}", rand::random::<u128>());
    let child = spawn(
        &wake,
        &[
            "/bin/sh".into(),
            "-c".into(),
            "sleep 30 & echo ready; wait".into(),
        ],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let mut owned = OwnedChild::new(child, &wake).unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(owned.child.stdout().unwrap()),
        &mut line,
    )
    .unwrap();
    let fd = std::fs::File::open("/dev/null").unwrap();
    let first_pin = fd.as_raw_fd();
    drop(fd);
    // Only deny SIGUSR1 on the first pinned fd, in this isolated test
    // process. Cleanup SIGKILL and every other syscall remain allowed.
    let ins = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let mut filter = [
        ins(0x20, 0, 0, 0),
        ins(0x15, 0, 5, libc::SYS_pidfd_send_signal as u32),
        ins(0x20, 0, 0, 16),
        ins(0x15, 0, 3, first_pin as u32),
        ins(0x20, 0, 0, 24),
        ins(0x15, 0, 1, libc::SIGUSR1 as u32),
        ins(0x06, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EPERM as u32),
        ins(0x06, 0, 0, libc::SECCOMP_RET_ALLOW),
    ];
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) },
        0
    );
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) },
        0
    );
    let before = super::super::agent_process_group::marked_count_for_test(&wake);
    let complete = signal_session(owned.child.id(), owned.birth, libc::SIGUSR1);
    std::thread::sleep(Duration::from_millis(100));
    let after = super::super::agent_process_group::marked_count_for_test(&wake);
    signal_session(owned.child.id(), owned.birth, libc::SIGKILL);
    let deadline = Instant::now() + Duration::from_secs(3);
    while owned.poll().ok().flatten().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if owned.status.is_none() {
        assert!(owned.child.id() > 1);
        let _ = owned.child.kill();
        let _ = owned.child.wait();
    }
    assert!(!complete, "the aggregate result must retain the EPERM");
    assert!(
        after < before,
        "later pinned members must still receive their signal ({before}->{after})"
    );
}
