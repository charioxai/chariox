// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// A pool with room for everything: only owner-set caps apply.
pub fn roomy() -> Arc<pool::Pool> {
    Arc::new(pool::Pool::new(1 << 50, false))
}

/// Provider tools such as OpenCode give a command socket streams, which
/// cannot be reopened by path: the stopped command still reads why.
#[cfg(target_os = "linux")]
#[test]
fn a_command_whose_error_stream_is_a_socket_is_told_why() {
    use std::io::Read;
    use std::os::fd::OwnedFd;
    let (mut ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut child = std::process::Command::new("sleep")
        .arg("10")
        .stderr(std::process::Stdio::from(OwnedFd::from(theirs)))
        .spawn()
        .unwrap();
    announce(child.id(), "chariox: stopped this command: a test reason\n");
    ours.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut told = [0u8; 128];
    let read = ours.read(&mut told).unwrap_or(0);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        String::from_utf8_lossy(&told[..read]),
        "chariox: stopped this command: a test reason\n"
    );
}

#[test]
fn a_bursty_writers_rate_is_what_it_wrote_over_two_seconds() {
    let mut window = std::collections::VecDeque::new();
    // 8 MiB at once, then nothing for three samples: 8 MiB/s on average.
    let mut rates = Vec::new();
    for tick in 0..16u64 {
        let writes = (tick / 4 + u64::from(tick % 4 > 0)) * 8 * MIB;
        rates.push(write_rate(&mut window, tick * 250, writes));
    }
    assert_eq!(rates[0], 0, "one sample has no rate");
    assert_eq!(
        rates[1],
        4 * MIB,
        "a first burst counts over the whole window"
    );
    for rate in &rates[8..] {
        assert!((7 * MIB..=9 * MIB).contains(rate), "{rates:?}");
    }
    // The same sample again changes nothing.
    assert_eq!(write_rate(&mut window, 15 * 250, 32 * MIB), rates[15]);
}

#[test]
fn memory_override_rejects_invalid_and_overflowing_limits() {
    for value in ["", "0", "-1", "NaN", "15", "18446744073709551615"] {
        assert!(configured_cap(Some(value)).is_err(), "{value}");
    }
    assert_eq!(configured_cap(Some("64")).unwrap(), Some(64 * MIB));
}

#[cfg(unix)]
#[test]
fn watchdog_kills_only_its_owned_memory_tree_and_names_the_limit() {
    // Force the portable watchdog; the Linux cgroup path has its own drill.
    let prepared = PreparedDomain::watchdog("watchdog-test", Some(24 * MIB), roomy());
    let mut sibling = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut child = std::process::Command::new("python3")
        .args([
            "-c",
            "import time; x=bytearray(48*1024*1024); time.sleep(30)",
        ])
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while domain.memory_limit_bytes().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let limited = domain.memory_limit_bytes();
    let sibling_alive = sibling.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    let _ = sibling.kill();
    let _ = sibling.wait();
    assert_eq!(limited, Some(24 * MIB));
    assert!(sibling_alive);
}

#[cfg(unix)]
#[test]
fn outside_end_uses_issued_ids_and_keeps_an_unrelated_process_alive() {
    let prepared = PreparedDomain::watchdog("watchdog-test", Some(64 * MIB), roomy());
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut sibling = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    domain.bind_key("outside-end-regression");
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while samples_for_key("outside-end-regression").is_empty()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(25));
    }
    let id = samples_for_key("outside-end-regression")
        .into_iter()
        .find(|row| row.pid == child.id())
        .unwrap()
        .process_id;
    assert!(stop_for_key("outside-end-regression", Some(child.id().to_string())).is_err());
    let result = stop_for_key("outside-end-regression", Some(id.clone()));
    let outside = outside_ended_for_key("outside-end-regression");
    let sibling_alive = sibling.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    let _ = sibling.kill();
    let _ = sibling.wait();
    assert_eq!(result.unwrap(), vec![id]);
    assert!(outside);
    assert!(sibling_alive);
}

#[cfg(unix)]
#[test]
fn shell_exec_keeps_owned_root_and_subsequent_children_addressable() {
    use std::io::{BufRead, Write};
    let mut child = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "read ready; exec /bin/sh -c 'sleep 30 & echo $!; wait'",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let original = crate::runtime::kernel_access::process::inspect(child.id())
        .unwrap()
        .0;
    let prepared = PreparedDomain::watchdog("watchdog-test", Some(64 * MIB), roomy());
    let domain = prepared.start(child.id()).unwrap();
    let key = format!("exec-tree-{}", child.id());
    domain.bind_key(&key);
    let wait_samples = |expected| {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let rows = samples_for_key(&key);
            if rows.len() >= expected || std::time::Instant::now() >= deadline {
                break rows;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let before = wait_samples(1);
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"exec-now\n")
        .unwrap();
    let mut descendant = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut descendant)
        .unwrap();
    let descendant: u32 = descendant.trim().parse().unwrap();
    let after = wait_samples(2);
    #[cfg(target_os = "macos")]
    let exec_changed_version = crate::runtime::kernel_access::process::inspect(child.id())
        .is_ok_and(|(current, _)| current.version != original.version);
    let stopped = stop_for_key(&key, None);
    let child_exited = child.try_wait().unwrap().is_some();
    // Cleanup also runs on the buggy base, where the watchdog has lost the root.
    if descendant > 1 && descendant <= i32::MAX as u32 {
        if let Ok((identity, parent)) = crate::runtime::kernel_access::process::inspect(descendant)
        {
            if parent == original.pid && identity.alive() {
                unsafe {
                    libc::kill(descendant as i32, libc::SIGKILL);
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(domain);
    assert_eq!(before.len(), 1);
    assert!(after
        .iter()
        .any(|row| row.pid == original.pid && row.process_id == before[0].process_id));
    assert!(
        after.iter().any(|row| row.pid == descendant),
        "children created after exec remain owned"
    );
    assert!(
        stopped.is_ok(),
        "the exec'd tree can be stopped through its retained owner"
    );
    assert!(child_exited, "stop waits for the owned tree to exit");
    #[cfg(target_os = "macos")]
    assert!(
        exec_changed_version,
        "the drill must cross Darwin's exec identity change"
    );
}

/// A child that detaches between samples is still observed and ended with its owner.
#[cfg(target_os = "linux")]
#[test]
fn without_a_cgroup_a_child_that_detached_is_observed_and_ended_with_its_owner() {
    use std::io::{BufRead, Write};
    let prepared = PreparedDomain::watchdog("detached-test", None, roomy());
    let script = "import os,time,sys\nsys.stdin.readline()\np=os.fork()\nif p==0:\n c=os.fork()\n if c==0:\n  os.setsid(); time.sleep(30); os._exit(0)\n print(c,flush=True); os._exit(0)\nos.waitpid(p,0); time.sleep(30)";
    let (program, args) = prepared.command("python3".into(), vec!["-c".into(), script.into()]);
    let mut child = prepared
        .joined(std::process::Command::new(program))
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut domain = prepared.start(child.id()).unwrap();
    let key = format!("detached-watchdog-{}", child.id());
    domain.bind_key(&key);
    child.stdin.take().unwrap().write_all(b"go\n").unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let detached: u32 = line.trim().parse().unwrap();
    let until = |condition: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !condition() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        condition()
    };
    let observed = until(&|| samples_for_key(&key).iter().any(|row| row.pid == detached));
    // The workload's own process ends first, as when a shell returns.
    let _ = child.kill();
    let _ = child.wait();
    domain.release(
        "detached-session",
        SessionProcessOwner::Agent("detached-agent".into()),
        None,
    );
    std::thread::sleep(4 * INTERVAL);
    let owner = SessionProcessOwner::Agent("detached-agent".into());
    let still_observed = released_keys_for_session("detached-session")
        .into_iter()
        .filter(|(row_owner, _)| *row_owner == owner)
        .flat_map(|(_, key)| samples_for_key(&key))
        .any(|row| row.pid == detached);
    stop_released(Some("detached-session"), Some(&owner));
    let ended = until(&|| !crate::test_support::process_alive(detached as i32));
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(detached as i32, libc::SIGKILL) };
    assert!(observed, "the detached child was missing from observations");
    assert!(
        still_observed,
        "the detached child was dropped when its parent ended"
    );
    assert!(ended, "the detached child outlived its owner");
}

#[cfg(unix)]
#[test]
fn watchdog_covers_children_created_after_shell_exec() {
    use std::io::Write;
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "read ready; exec /bin/sh -c 'python3 -c \"import time; x=bytearray(48*1024*1024); time.sleep(30)\" & wait'"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let prepared = PreparedDomain::watchdog("watchdog-test", Some(24 * MIB), roomy());
    let domain = prepared.start(child.id()).unwrap();
    let key = format!("watchdog-exec-{}", child.id());
    domain.bind_key(&key);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while samples_for_key(&key).is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"exec-now\n")
        .unwrap();
    // The child over the cap is the command stopped; the shell waiting on it
    // then ends by itself.
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    let mut exited = child.try_wait().unwrap().is_some();
    while !exited && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
        exited = child.try_wait().unwrap().is_some();
    }
    let _ = child.kill();
    let _ = child.wait();
    drop(domain);
    assert!(
        exited,
        "the child created after exec was not stopped at the cap"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a writable cgroup-v2 delegated parent"]
fn linux_controller_ends_a_runaway_before_the_oom_killer() {
    let prepared = PreparedDomain::in_pool("test-unit", Some(32 * MIB), roomy()).unwrap();
    let path = prepared
        .cgroup()
        .expect("cgroup delegation required")
        .path()
        .to_owned();
    let (program,args)=prepared.command("python3".into(),vec!["-c".into(),"import time; blocks=[]\nfor n in range(16):\n blocks.append(bytearray(4*1024*1024)); time.sleep(.04)\ntime.sleep(30)".into()]);
    let mut child = prepared
        .joined(std::process::Command::new(program))
        .args(args)
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while domain.memory_limit_bytes().is_none() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    let limit = domain.memory_limit_bytes();
    let mut exited = child.try_wait().unwrap().is_some();
    while !exited && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
        exited = child.try_wait().unwrap().is_some();
    }
    // The owner's unit carries the memory controller; the leaf only tells
    // workloads apart.
    let events = std::fs::read_to_string(path.parent().unwrap().join("memory.events")).unwrap();
    let _ = child.kill();
    let _ = child.wait();
    drop(domain);
    assert!(
        exited,
        "the resource controller must end the runaway without test cleanup"
    );
    assert_eq!(
        limit,
        Some(32 * MIB),
        "the controller must name the configured limit"
    );
    assert!(
        events.lines().any(|line| line == "oom 0"),
        "controller must end the tree without kernel OOM: {events}"
    );
    assert!(
        events.lines().any(|line| line == "oom_kill 0"),
        "controller must own the stop: {events}"
    );
    assert!(!path.exists());
}

// What an owner started before a restart still counts against the limit its
// current workload runs under.
#[cfg(unix)]
#[test]
fn watchdog_counts_an_owners_workloads_together() {
    let hog = || {
        std::process::Command::new("python3")
            .args([
                "-c",
                "import time; x=bytearray(28*1024*1024); time.sleep(30)",
            ])
            .spawn()
            .unwrap()
    };
    let (mut first, mut second) = (hog(), hog());
    let pool = roomy();
    let first_domain = PreparedDomain::watchdog("one-owner", Some(48 * MIB), pool.clone())
        .start(first.id())
        .unwrap();
    let second_domain = PreparedDomain::watchdog("one-owner", Some(48 * MIB), pool)
        .start(second.id())
        .unwrap();
    // Callers bind each workload's run key, which is what the registry lists.
    first_domain.bind_key("owner-run-1");
    second_domain.bind_key("owner-run-2");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while first_domain.memory_limit_bytes().is_none()
        && second_domain.memory_limit_bytes().is_none()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Each workload alone is under the limit; the owner's total is not. Ending
    // one workload brings the total back under it, so only one need be stopped.
    let limited = (
        first_domain.memory_limit_bytes(),
        second_domain.memory_limit_bytes(),
    );
    let _ = first.kill();
    let _ = second.kill();
    let _ = first.wait();
    let _ = second.wait();
    assert!(
        limited.0 == Some(48 * MIB) || limited.1 == Some(48 * MIB),
        "the owner's workloads together passed the limit and none was stopped: {limited:?}"
    );
}

/// Samples until `pid` is listed, for up to three seconds. A watch reads a
/// table the sampler published, and the kernel warms the sampler at startup, so
/// the first sample here waits for it too instead of failing with `Short`.
#[cfg(unix)]
pub(super) fn sample_until_listed(
    tree: &mut sampling::ProcessTree,
    pid: u32,
) -> Vec<ProcessSample> {
    sampling::warm_up().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let samples = tree.sample().unwrap();
        if samples.iter().any(|sample| sample.pid == pid) || std::time::Instant::now() >= deadline {
            return samples;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
#[test]
fn a_root_unreadable_at_start_is_listed_and_counted_once_readable() {
    // A process still executing its program is unreadable for a moment, as a
    // fresh terminal shell is on a host without cgroup delegation (macOS has
    // none): the watch has no cgroup to find the root in.
    for errno in [libc::EACCES, libc::ENOENT] {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut tree = {
            let _unreadable =
                crate::runtime::kernel_access::process::fault::inject(child.id(), errno);
            sampling::ProcessTree::new(child.id())
        };
        let mut samples = sample_until_listed(&mut tree, child.id());
        // Linux can report no memory yet for a program that has only just started.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline
            && !samples
                .iter()
                .any(|sample| sample.pid == child.id() && sample.resident_set_bytes > 0)
        {
            std::thread::sleep(Duration::from_millis(20));
            samples = tree.sample().unwrap();
        }
        let commands = tree.commands(&samples);
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            samples.iter().any(|sample| sample.pid == child.id()),
            "errno {errno}: the root never appears in the feed"
        );
        assert!(
            commands
                .get(&child.id())
                .is_some_and(|(resident, _)| *resident > 0),
            "errno {errno}: the root's memory is not counted for limits and pressure: {commands:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_root_unreadable_for_one_sample_stays_owned() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut tree = sampling::ProcessTree::new(child.id());
    let before = sample_until_listed(&mut tree, child.id());
    let during = {
        let _unreadable =
            crate::runtime::kernel_access::process::fault::inject(child.id(), libc::ENOENT);
        tree.sample().unwrap()
    };
    let after = tree.sample().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(before.iter().any(|sample| sample.pid == child.id()));
    assert!(during.iter().any(|sample| sample.pid == child.id()));
    assert!(
        after.iter().any(|sample| sample.pid == child.id()),
        "one unreadable sample ended ownership of the root"
    );
}

#[cfg(unix)]
#[test]
fn a_sampler_short_of_resources_keeps_ownership_beyond_the_unreadable_grace() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut tree = sampling::ProcessTree::new(child.id());
    let before = sample_until_listed(&mut tree, child.id());
    let mut skipped = 0;
    let mut initial_roots = Vec::new();
    for errno in [libc::EMFILE, libc::ENFILE, libc::EAGAIN, libc::ENOMEM] {
        let mut initial = {
            let _fault = crate::runtime::kernel_access::process::fault::inject(child.id(), errno);
            let mut initial = sampling::ProcessTree::new(child.id());
            for _ in 0..16 {
                if matches!(tree.sample(), Err(sampling::SamplingError::Short(code)) if code == errno)
                {
                    skipped += 1;
                }
                let _ = initial.sample();
            }
            initial
        };
        initial_roots.push(
            initial
                .sample()
                .unwrap()
                .iter()
                .any(|sample| sample.pid == child.id()),
        );
    }
    let after = tree.sample().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        skipped, 64,
        "resource failures must skip the sample, not age ownership"
    );
    assert!(
        initial_roots.into_iter().all(|listed| listed),
        "a shortage abandoned an initially unreadable root"
    );
    assert!(
        before.iter().any(|old| after
            .iter()
            .any(|new| old.pid == child.id() && new.process_id == old.process_id)),
        "resource pressure discarded the process identity"
    );
}

/// Reading the process table fails with `errno` until dropped.
#[cfg(unix)]
struct TableReadFailing(u32);
#[cfg(unix)]
impl TableReadFailing {
    /// Only the tree rooted at `root` sees the failure.
    fn with(root: u32, errno: i32) -> Self {
        sampling::table_failure::set(root, Some(errno));
        Self(root)
    }
}
#[cfg(unix)]
impl Drop for TableReadFailing {
    fn drop(&mut self) {
        sampling::table_failure::set(self.0, None);
    }
}

#[cfg(unix)]
fn watched_sleep(unit: &str) -> (std::process::Child, ProcessDomain, String) {
    let child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let domain = PreparedDomain::watchdog(unit, None, roomy())
        .start(child.id())
        .unwrap();
    let key = format!("{unit}-{:016x}", rand::random::<u64>());
    domain.bind_key(&key);
    (child, domain, key)
}

/// A hot reload ends the children the kernel leaves behind; a sample running
/// then must not stop the tree it watches, which the new program adopts.
#[cfg(unix)]
#[test]
fn a_kernel_short_of_resources_for_a_moment_keeps_the_tree_it_watches() {
    let (mut child, _domain, key) = watched_sleep("descriptors-short");
    let pid = child.id();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !samples_for_key(&key).iter().any(|sample| sample.pid == pid) {
        assert!(std::time::Instant::now() < deadline, "never sampled");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut outcomes = Vec::new();
    for errno in [libc::EMFILE, libc::ENFILE, libc::EAGAIN, libc::ENOMEM] {
        let failing = TableReadFailing::with(pid, errno);
        std::thread::sleep(Duration::from_millis(350));
        let held = samples_for_key(&key);
        std::thread::sleep(Duration::from_secs(1));
        let kept = child.try_wait().unwrap().is_none();
        let unchanged = samples_for_key(&key) == held;
        drop(failing);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let sampled_again = loop {
            if samples_for_key(&key).iter().any(|sample| {
                sample.pid == pid
                    && held.iter().any(|old| {
                        old.process_id == sample.process_id
                            && old.sampled_at_ms < sample.sampled_at_ms
                    })
            }) {
                break true;
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        outcomes.push((errno, kept, unchanged, sampled_again));
    }
    let _ = child.kill();
    let _ = child.wait();
    for (errno, kept, unchanged, sampled_again) in outcomes {
        assert!(
            kept,
            "errno {errno}: sampler ended the tree because ps could not start"
        );
        assert!(
            unchanged,
            "errno {errno}: last known samples were changed during a shortage"
        );
        assert!(
            sampled_again,
            "errno {errno}: sampling did not resume with the same process identity"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_missing_ps_keeps_the_last_snapshot_without_ending_work() {
    let (mut child, _domain, key) = watched_sleep("ps-missing");
    // Park the watch between ticks once it has recorded an initial good sample,
    // so no in-flight refresh can overwrite the snapshot after ENOENT is armed.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let resume = loop {
        let resume = pause_sampling_for_key(&key);
        if samples_for_key(&key)
            .iter()
            .any(|sample| sample.pid == child.id())
        {
            break resume;
        }
        drop(resume);
        assert!(
            std::time::Instant::now() < deadline,
            "watched sleep was never sampled"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let before = samples_for_key(&key);
    let failing = TableReadFailing::with(child.id(), libc::ENOENT);
    // Drive two complete watch ticks explicitly while table reads fail with ENOENT.
    drop(resume);
    let resume = pause_sampling_for_key(&key);
    drop(resume);
    let resume = pause_sampling_for_key(&key);
    let hits = sampling::table_failure::hits(child.id());
    let alive = child.try_wait().unwrap().is_none();
    let after = samples_for_key(&key);
    drop(failing);
    drop(resume);
    let _ = child.kill();
    let _ = child.wait();
    assert!(hits >= 2, "expected failed refresh ticks, saw {hits}");
    assert!(alive, "a failed sampler refresh ended running work");
    assert_eq!(
        before, after,
        "failed refresh replaced the last good sample"
    );
}

/// Linux keeps the process table in /proc, which the sampler reads itself:
/// starting `ps` five times a second cost more CPU than the watches it served.
/// A kernel with no `ps` on its PATH watches and lists its work all the same.
#[cfg(target_os = "linux")]
#[test]
fn a_linux_watch_lists_its_work_without_ps() {
    crate::test_support::isolated_env_test!();
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let empty = crate::test_support::TestWorktree::new("no-ps");
    std::env::set_var("PATH", empty.path());
    let started = PreparedDomain::watchdog("no-ps", None, roomy()).start(child.id());
    let listed = started.as_ref().ok().map(|domain| {
        let key = format!("no-ps-{:016x}", rand::random::<u64>());
        domain.bind_key(&key);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let samples = samples_for_key(&key);
            if samples.iter().any(|sample| sample.pid == child.id())
                || std::time::Instant::now() >= deadline
            {
                break samples;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let _ = child.kill();
    let _ = child.wait();
    let samples = listed.unwrap_or_else(|| panic!("the watch did not start: {:?}", started.err()));
    let sample = samples
        .iter()
        .find(|sample| sample.pid == child.id())
        .expect("the watched sleep was never listed");
    assert_eq!(sample.command, "sleep");
    assert!(sample.resident_set_bytes > 0, "{sample:?}");
}

/// The sampler reads the process table five times a second while watches
/// read it. Reading every stat file at every tick cost a kernel seconds of CPU
/// a minute on a host of thousands of processes, so a process it already read
/// is not read again. Only the reads of the processes this test starts count:
/// what other programs start and end on the host does not matter.
#[cfg(target_os = "linux")]
#[test]
fn the_sampler_reads_a_process_it_knows_no_more() {
    const STARTED: u64 = 64;
    const TICKS: u64 = 10;
    sampling::warm_up().unwrap();
    let mut started = (0..STARTED)
        .map(|_| {
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap()
        })
        .collect::<Vec<_>>();
    for child in &started {
        sampling::table_reads::watch(child.id());
    }
    // The sampler ticks on its own every 200 ms while it is asked.
    let ticks = |count: u64| {
        for _ in 0..count {
            let _ = sampling::process_rows(std::process::id());
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    ticks(TICKS);
    // One that starts now is read: the count sees the sampler's reads.
    let mut late = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    sampling::table_reads::watch(late.id());
    ticks(TICKS);
    let reads = started
        .iter()
        .map(|child| sampling::table_reads::take(child.id()))
        .sum::<u64>();
    let late_reads = sampling::table_reads::take(late.id());
    for child in started.iter_mut().chain([&mut late]) {
        let _ = child.kill();
        let _ = child.wait();
    }
    // Reading the started processes at every tick is STARTED reads a tick;
    // a process is read again only when Linux renews its /proc entry.
    assert!(
        reads <= 3 * STARTED,
        "the sampler read {STARTED} processes {reads} times in {} ticks",
        2 * TICKS
    );
    assert!(late_reads > 0, "the sampler never read a new process");
}

/// A tree whose `ps` fails does not make the trees of other tests (or other
/// workloads) lose their samples or refuse to start.
#[cfg(unix)]
#[test]
fn a_table_failure_for_one_tree_leaves_every_other_tree_alone() {
    let (mut failing_child, _failing_domain, _) = watched_sleep("fault-scoped");
    let (mut other, _other_domain, key) = watched_sleep("fault-other");
    let failing = TableReadFailing::with(failing_child.id(), libc::ENOENT);
    let mut third = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let started = PreparedDomain::watchdog("fault-third", None, roomy()).start(third.id());
    let first = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let sampled_on = loop {
        let latest = samples_for_key(&key)
            .iter()
            .map(|sample| sample.sampled_at_ms)
            .max()
            .unwrap_or(0);
        if latest > first || std::time::Instant::now() >= deadline {
            break latest > first;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let other_alive = other.try_wait().unwrap().is_none();
    drop(failing);
    for child in [&mut failing_child, &mut other, &mut third] {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(started.is_ok(), "another tree's failure refused a start");
    assert!(
        sampled_on,
        "another tree's failure stopped this tree's samples"
    );
    assert!(other_alive, "another tree's failure ended this tree");
}

// MP-08 / MP-09 / MP-10 / MP-11: disk is active-process I/O, never filesystem capacity.
#[cfg(target_os = "linux")]
#[test]
fn disk_io_sample_reports_real_owned_process_writes() {
    use std::io::Write;
    let file = std::env::temp_dir().join(format!("machines-disk-{:016x}", rand::random::<u64>()));
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import os,sys; f=open(sys.argv[1],'wb'); f.write(b'x'*1048576); f.flush(); os.fsync(f.fileno()); print('ready',flush=True); sys.stdin.readline()"])
        .arg(&file).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    use std::io::BufRead;
    let mut ready = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let rows = sample_until_listed(&mut sampling::ProcessTree::new(child.id()), child.id());
    child.stdin.take().unwrap().write_all(b"done\n").unwrap();
    child.wait().unwrap();
    std::fs::remove_file(file).unwrap();
    let row = rows.iter().find(|row| row.pid == child.id()).unwrap();
    let wire = serde_json::to_value(row).unwrap();
    assert!(
        wire["disk_io_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes >= 1048576),
        "the shared process sample carries actual disk I/O: {wire}"
    );
}

/// The line a paused command is told reaches the pipe an agent's tool reads
/// the command's error stream from, not only a file.
#[cfg(target_os = "linux")]
#[test]
fn a_notice_reaches_the_pipe_a_tool_reads_the_error_stream_from() {
    use std::io::Read;
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let notice = "chariox: this command is paused while it grows for memory.\n";
    announce(child.id(), notice);
    let mut heard = vec![0; notice.len()];
    child.stderr.take().unwrap().read_exact(&mut heard).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(String::from_utf8(heard).unwrap(), notice);
}

/// Row 2118: a command that does nothing is measured every 15 s at most, but its last
/// measurement counted for 5 s only: it left Machines and could not be stopped there.
#[cfg(unix)]
#[test]
fn a_quiet_command_stays_listed_between_its_measurements() {
    let key = format!("quiet-listed-{:016x}", rand::random::<u64>());
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let domain = PreparedDomain::watchdog("quiet-listed-test", None, roomy())
        .start(child.id())
        .unwrap();
    domain.bind_key(&key);
    let listed = || {
        samples_for_key(&key)
            .iter()
            .any(|sample| sample.pid == child.id())
    };
    let ready = std::time::Instant::now() + Duration::from_secs(5);
    while !listed() && std::time::Instant::now() < ready {
        std::thread::sleep(Duration::from_millis(25));
    }
    // The first gap longer than 5 s begins about 10 s in and lasts 8 s.
    let began = std::time::Instant::now();
    let mut missing = Vec::new();
    while began.elapsed() < Duration::from_secs(20) {
        if !listed() {
            missing.push(began.elapsed().as_millis());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = child.kill();
    let _ = child.wait();
    let ended = std::time::Instant::now();
    let gone = || samples_for_key(&key).is_empty();
    while !gone() && ended.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left_after = ended.elapsed();
    drop(domain);
    assert!(missing.is_empty(), "not listed at {missing:?} ms");
    assert!(
        left_after < Duration::from_millis(FRESH_SAMPLE_MS + 1_000),
        "an ended command left the list only after {left_after:?}"
    );
}

#[cfg(unix)]
#[test]
fn an_old_measurement_counts_only_while_its_process_runs() {
    let (mut child, _domain, key) = watched_sleep("old-measurement");
    let pid = child.id();
    let ready = std::time::Instant::now() + Duration::from_secs(5);
    while !samples_for_key(&key).iter().any(|sample| sample.pid == pid) {
        assert!(std::time::Instant::now() < ready, "never sampled");
        std::thread::sleep(Duration::from_millis(25));
    }
    let state = observation_for_key(&key).unwrap();
    // Held throughout, so no later sample changes what is asked about.
    let observation = state.lock().unwrap();
    let sampled_at = observation.samples[0].sampled_at_ms;
    let counted = |age_ms: u64| observation.current_samples(sampled_at + age_ms).count();
    let next_due = IDLE_MAX_INTERVAL.as_millis() as u64;
    assert_eq!(counted(FRESH_SAMPLE_MS), 1);
    assert_eq!(counted(next_due), 1, "the next measurement is not due yet");
    assert_eq!(
        counted(KEPT_SAMPLE_MS + 1),
        0,
        "a watch that measures no more tells nothing"
    );
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(counted(FRESH_SAMPLE_MS), 1);
    assert_eq!(counted(FRESH_SAMPLE_MS + 1), 0, "the command has ended");
}

#[cfg(unix)]
#[test]
fn quiet_watch_backs_off_sampling_interval_when_idle() {
    let key = format!("idle-backoff-{:016x}", rand::random::<u64>());
    let prepared = PreparedDomain::watchdog("idle-backoff-test", None, roomy());
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    domain.bind_key(&key);
    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while samples_for_key(&key).is_empty() && std::time::Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        !samples_for_key(&key).is_empty(),
        "watch must produce an initial sample"
    );

    // Wait past the initial full-cadence startup window (8 * 250 ms + ramp to coarse cadence).
    std::thread::sleep(Duration::from_secs(4));
    let baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let mut seen_sampled_at = std::collections::BTreeSet::new();
    let measure_until = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < measure_until {
        if let Some(sampled_at) = samples_for_key(&key)
            .iter()
            .map(|sample| sample.sampled_at_ms)
            .max()
            .filter(|&ts| ts > baseline)
        {
            seen_sampled_at.insert(sampled_at);
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let _ = child.kill();
    let _ = child.wait();
    drop(domain);

    assert!(
        (1..=3).contains(&seen_sampled_at.len()),
        "steady idle watch should back off to coarse cadence instead of 4 Hz (observed {} distinct samples in 3s: {:?})",
        seen_sampled_at.len(),
        seen_sampled_at
    );
}

#[test]
fn idle_watch_interval_backs_off_to_fifteen_seconds() {
    for quiet in 0..IDLE_BACKOFF_TICKS {
        assert_eq!(
            watch_interval(quiet),
            INTERVAL,
            "quiet tick {quiet} must remain at full 250ms cadence"
        );
    }
    assert_eq!(
        watch_interval(IDLE_BACKOFF_TICKS),
        Duration::from_millis(500)
    );
    assert_eq!(
        watch_interval(IDLE_BACKOFF_TICKS + 1),
        Duration::from_secs(1)
    );
    assert_eq!(
        watch_interval(IDLE_BACKOFF_TICKS + 2),
        Duration::from_secs(2)
    );
    assert_eq!(
        watch_interval(IDLE_BACKOFF_TICKS + 3),
        Duration::from_secs(4)
    );
    assert_eq!(
        watch_interval(IDLE_BACKOFF_TICKS + 4),
        Duration::from_secs(8)
    );
    assert_eq!(
        watch_interval(IDLE_BACKOFF_TICKS + 5),
        Duration::from_secs(15)
    );
    assert_eq!(watch_interval(IDLE_BACKOFF_TICKS + 5), IDLE_MAX_INTERVAL);
    assert_eq!(watch_interval(u8::MAX), IDLE_MAX_INTERVAL);
}

#[cfg(target_os = "linux")]
#[test]
fn idle_proc_cache_shares_stat_reads_across_idle_watchers() {
    let pid = std::process::id();
    sampling::reset_idle_proc_cache_for_test();

    let first = sampling::sample_cached_pids_for_test(&[pid], Duration::from_secs(5))
        .expect("initial cached read should succeed");
    assert_eq!(first, 1);
    assert_eq!(sampling::idle_stat_reads_for_test(), 1);

    // A second idle watcher sampling the same PID within the cache window
    // reuses the shared /proc read instead of re-opening /proc/<pid>/stat.
    let second = sampling::sample_cached_pids_for_test(&[pid], Duration::from_secs(5))
        .expect("second cached read should hit cache");
    assert_eq!(second, 1);
    assert_eq!(sampling::idle_stat_reads_for_test(), 1);

    // Once the cache window expires, a fresh /proc read runs.
    std::thread::sleep(Duration::from_millis(25));
    let refreshed = sampling::sample_cached_pids_for_test(&[pid], Duration::from_millis(10))
        .expect("expired cache read should refresh");
    assert_eq!(refreshed, 1);
    assert_eq!(sampling::idle_stat_reads_for_test(), 2);
}

#[cfg(target_os = "linux")]
#[test]
fn row2252_running_command_tolerates_turn_start_clock_slack_and_names_effective_program() {
    let key = format!("row2252-cmd-slack-{:016x}", rand::random::<u64>());
    let prepared = PreparedDomain::watchdog("row2252-cmd-slack", None, roomy());
    // Emulate a provider harness (python3) launching a shell command (`sh -c "sleep 30"`).
    let mut provider = crate::process_spawn::command("python3")
        .args([
            "-c",
            "import subprocess, time; p = subprocess.Popen(['sh', '-c', 'sleep 30']); time.sleep(30)",
        ])
        .spawn()
        .unwrap();
    let domain = prepared.start(provider.id()).unwrap();
    domain.bind_key(&key);

    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut found = None;
    while std::time::Instant::now() < ready_deadline {
        let now_ms = crate::session::unix_epoch_ms();
        if let Some(cmd) = running_command_for_key(&key, None, now_ms) {
            if cmd.0 != "sh" || samples_for_key(&key).iter().any(|s| s.command == "sleep") {
                found = Some((cmd, now_ms));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let ((label, started_at_ms), now_ms) = found.expect("watched child command must be sampled");
    let within_slack = running_command_for_key(&key, Some(started_at_ms + 1_500), now_ms);
    let too_old = running_command_for_key(&key, Some(started_at_ms + 10_000), now_ms);

    let _ = provider.kill();
    let _ = provider.wait();
    drop(domain);

    assert_eq!(
        label, "sleep",
        "running_command_for_key should report the effective child program rather than the wrapper shell"
    );
    assert_eq!(
        within_slack.as_ref().map(|(name, _)| name.as_str()),
        Some("sleep"),
        "a command started within clock-rounding slack of turn_started_at_ms must still count as active work"
    );
    assert_eq!(
        too_old, None,
        "a command started well before the turn must still be ignored"
    );
}

#[cfg(unix)]
fn count_distinct_samples_after(key: &str, baseline: u64, window: Duration) -> usize {
    let mut seen = std::collections::BTreeSet::new();
    let measure_until = std::time::Instant::now() + window;
    while std::time::Instant::now() < measure_until {
        if let Some(ts) = samples_for_key(key)
            .iter()
            .map(|sample| sample.sampled_at_ms)
            .max()
            .filter(|&ts| ts > baseline)
        {
            seen.insert(ts);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    seen.len()
}

#[cfg(unix)]
#[test]
fn row_2383_backed_off_watch_wakes_on_terminal_line_and_quiet_wake_backs_off_again() {
    let key = format!("wake-backoff-{:016x}", rand::random::<u64>());
    let prepared = PreparedDomain::watchdog("wake-backoff-test", None, roomy());
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    domain.bind_key(&key);
    bind_terminal_for_key(&key, true);

    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while samples_for_key(&key).is_empty() && std::time::Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!samples_for_key(&key).is_empty());

    // Wait until the idle watch has entered multi-second backoff (8*250ms + 0.5s + 1s + 2s + 4s).
    std::thread::sleep(Duration::from_secs(6));
    let before_submit = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);

    // Submitting a terminal line must wake the backed-off watch at once (<1s)
    // and hold full cadence while the submitted line runs.
    let wake_start = std::time::Instant::now();
    submit_line_for_key(&key, true);
    let wake_deadline = wake_start + Duration::from_secs(1);
    while samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0)
        <= before_submit
    {
        assert!(
            std::time::Instant::now() < wake_deadline,
            "backed-off watch did not wake within 1s after submit_line_for_key"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    line_started_for_key(&key);
    let active_baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let active_count =
        count_distinct_samples_after(&key, active_baseline, Duration::from_millis(1600));
    assert!(
        active_count >= 4,
        "watch backed off while a terminal line was running (saw only {active_count} samples in 1.6s)"
    );

    // Finishing the line returns the idle shell to coarse backoff, and a one-shot
    // `wake_for_key` (e.g. turn start or new tool call) wakes it at once (<1s),
    // then lets it back off again if no process activity follows.
    line_finished_for_key(&key, &[]);
    std::thread::sleep(Duration::from_secs(6));
    let before_wake = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let wake_at = std::time::Instant::now();
    wake_for_key(&key);
    let turn_deadline = wake_at + Duration::from_secs(1);
    while samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0)
        <= before_wake
    {
        assert!(
            std::time::Instant::now() < turn_deadline,
            "backed-off watch did not wake within 1s after wake_for_key"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // With no process activity following the wake, the watch must slow back down.
    std::thread::sleep(Duration::from_secs(6));
    let quiet_baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let quiet_count = count_distinct_samples_after(&key, quiet_baseline, Duration::from_secs(3));

    let _ = child.kill();
    let _ = child.wait();
    drop(domain);

    assert!(
        quiet_count <= 2,
        "quiet watch stayed at fast cadence after one-shot wake_for_key (saw {quiet_count} samples in 3s)"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn row_2383_busy_process_keeps_full_cadence_without_backing_off() {
    let key = format!("busy-cadence-{:016x}", rand::random::<u64>());
    let prepared = PreparedDomain::watchdog("busy-cadence-test", None, roomy());
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "while :; do :; done"])
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    domain.bind_key(&key);

    // Wait past IDLE_BACKOFF_TICKS (2s) plus stabilization so lifetime average
    // CPU% is steady (~1000 millicores) while real per-tick CPU time keeps rising.
    std::thread::sleep(Duration::from_secs(5));
    let baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let seen = count_distinct_samples_after(&key, baseline, Duration::from_millis(1600));

    let _ = child.kill();
    let _ = child.wait();
    drop(domain);

    assert!(
        seen >= 4,
        "CPU-active process backed off instead of staying at full cadence (saw {seen} samples in 1.6s)"
    );
}

#[cfg(unix)]
#[test]
fn row_2383_active_turn_wakes_backed_off_watch_then_backs_off_when_quiet() {
    let key = format!("turn-store-{:016x}", rand::random::<u64>());
    let prepared = PreparedDomain::watchdog("turn-store-test", None, roomy());
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    domain.bind_key(&key);

    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while samples_for_key(&key).is_empty() && std::time::Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    std::thread::sleep(Duration::from_secs(6));
    let before_turn = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);

    // Starting an agent turn wakes a backed-off watch immediately...
    let store = crate::app::ActiveTurnStore::default();
    let wake_at = std::time::Instant::now();
    store.start(crate::app::ActiveTurnState::new(
        "sess-turn-store".into(),
        "agent-turn-store".into(),
        "prompt-1".into(),
        key.clone(),
    ));
    let wake_deadline = wake_at + Duration::from_secs(1);
    while samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0)
        <= before_turn
    {
        assert!(
            std::time::Instant::now() < wake_deadline,
            "ActiveTurnStore::start did not wake backed-off watch within 1s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // ...and while the turn merely waits quietly for the model, the watch slows
    // back down instead of polling at 4 Hz for minutes.
    std::thread::sleep(Duration::from_secs(6));
    let quiet_baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let quiet_count = count_distinct_samples_after(&key, quiet_baseline, Duration::from_secs(3));
    assert!(
        store.get(&key).is_some(),
        "turn should still be active during quiet backoff check"
    );

    let _ = child.kill();
    let _ = child.wait();
    drop(domain);

    assert!(
        quiet_count <= 2,
        "quiet waiting agent turn pinned watch at fast cadence (saw {quiet_count} samples in 3s)"
    );
}

#[test]
fn row_2383_observe_provider_tool_signals_only_newly_opened_tools() {
    let mut activity = crate::app::ActivePromptState::default();
    let open_1 = serde_json::to_vec(&serde_json::json!({
        "id": "call-1",
        "tool": "bash",
        "status": "running"
    }))
    .unwrap();
    let done_1 = serde_json::to_vec(&serde_json::json!({
        "id": "call-1",
        "tool": "bash",
        "status": "completed"
    }))
    .unwrap();
    let open_2 = serde_json::to_vec(&serde_json::json!({
        "id": "call-2",
        "tool": "bash",
        "status": "running"
    }))
    .unwrap();

    assert!(activity.observe_provider_tool(Some("call-1"), &open_1));
    assert!(!activity.observe_provider_tool(Some("call-1"), &open_1));
    assert!(!activity.observe_provider_tool(Some("call-1"), &done_1));
    assert!(activity.observe_provider_tool(Some("call-2"), &open_2));
}

#[cfg(target_os = "linux")]
#[test]
fn row_2383_open_tool_caps_backoff_and_catches_late_busy_child() {
    assert_eq!(
        watch_interval_capped(u8::MAX, OPEN_TOOL_MAX_INTERVAL),
        OPEN_TOOL_MAX_INTERVAL
    );

    let key = format!("open-tool-late-{:016x}", rand::random::<u64>());
    let dir = crate::test_support::TestTempDir::new("open-tool-late");
    let fifo = dir.path().join("go.fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success(), "mkfifo failed");
    // Blocking on a FIFO keeps the shell completely quiet (0% CPU, no child spawns)
    // while waiting past IDLE_BACKOFF_TICKS, then starts a busy child once signalled.
    let script = format!("read -r _ < {:?}; sh -c 'while :; do :; done' & wait", fifo);
    let prepared = PreparedDomain::watchdog("open-tool-late-test", None, roomy());
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .spawn()
        .unwrap();
    let domain = prepared.start(child.id()).unwrap();
    domain.bind_key(&key);
    set_open_tools_for_key(&key, Some(vec![]), true);

    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while samples_for_key(&key).is_empty() && std::time::Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(25));
    }

    // Wait past IDLE_BACKOFF_TICKS so the watch reaches its capped 1 s
    // open-tool backoff instead of 15 s.
    std::thread::sleep(Duration::from_secs(5));
    let capped_baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let capped_count =
        count_distinct_samples_after(&key, capped_baseline, Duration::from_millis(3200));
    assert!(
        (2..=5).contains(&capped_count),
        "quiet open-tool watch should sample around 1 Hz cap (saw {capped_count} samples in 3.2s)"
    );
    let before_pids = samples_for_key(&key)
        .into_iter()
        .map(|sample| sample.pid)
        .collect::<std::collections::BTreeSet<_>>();

    // Now start a late busy child inside the open tool with no external wake.
    let started_at = std::time::Instant::now();
    std::fs::write(&fifo, "go\n").unwrap();
    let detect_deadline = started_at + Duration::from_secs(2);
    while !samples_for_key(&key)
        .iter()
        .any(|sample| !before_pids.contains(&sample.pid))
    {
        assert!(
            std::time::Instant::now() < detect_deadline,
            "open-tool watch failed to notice late-starting child within 2 s"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    // Once the late busy child starts, the watch snaps back to full 250 ms cadence.
    let busy_baseline = samples_for_key(&key)
        .iter()
        .map(|sample| sample.sampled_at_ms)
        .max()
        .unwrap_or(0);
    let seen = count_distinct_samples_after(&key, busy_baseline, Duration::from_millis(1600));

    set_open_tools_for_key(&key, None, false);
    let _ = child.kill();
    let _ = child.wait();
    drop(domain);

    assert!(
        seen >= 4,
        "watch did not hold full cadence after late busy child started (saw {seen} samples in 1.6s)"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn row3125_parallel_tools_leave_an_open_question_in_place() {
    let (a, b) = provider_keys();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "cat -v; true"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_provider_key(&a);
    domain.bind_provider_key(&b);
    let mut calls = crate::app::ActivePromptState::default();
    calls.observe_provider_tool(
        None,
        br#"{"id":"one","tool":"bash","status":"running","input":{"command":"cat -v"}}"#,
    );
    set_open_tools_for_key(&a, calls.open_tools(), true);
    let later = crate::session::unix_epoch_ms() + QUIET_AFTER_MS + 60_000;
    let still = || still_command_for_key(&a, 0, later);
    for _ in 0..80 {
        if still().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let paused = pause_sampling_for_key(&a);
    let first = still().expect("first command was reported");
    let mut other = crate::app::ActivePromptState::default();
    let event = br#"{"id":"two","tool":"bash","status":"running","input":{"command":"cat -u"}}"#;
    other.observe_provider_tool(None, event);
    set_open_tools_for_key(&b, other.open_tools(), true);
    assert_eq!(still().as_ref(), Some(&first), "another run opened a call");
    calls.observe_provider_tool(None, event);
    set_open_tools_for_key(&a, calls.open_tools(), true);
    assert_eq!(
        still().as_ref(),
        Some(&first),
        "same run opened a parallel call"
    );
    calls.observe_provider_tool(None, br#"{"id":"two","status":"completed"}"#);
    set_open_tools_for_key(&a, calls.open_tools(), false);
    set_open_tools_for_key(&b, None, false);
    assert_eq!(still().as_ref(), Some(&first), "both other calls ended");
    set_open_tools_for_key(&a, None, false);
    assert!(still().is_none());
    drop(paused);
    drop(provider.stdin.take());
    provider.wait().unwrap();
}

#[cfg(target_os = "linux")]
fn provider_keys() -> (String, String) {
    let id = rand::random::<u64>();
    (format!("row3125-a-{id}"), format!("row3125-b-{id}"))
}

#[cfg(target_os = "linux")]
#[test]
fn row3125_a_shared_provider_cannot_reassign_a_returned_calls_child() {
    let (a, b) = provider_keys();
    let mut provider = crate::process_spawn::command("sh")
        .args(["-c", "cat -v; true"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let domain = PreparedDomain::for_tests().start(provider.id()).unwrap();
    domain.bind_provider_key(&a);
    domain.bind_provider_key(&b);
    let paused = pause_sampling_for_key(&a);
    let mut calls = crate::app::ActivePromptState::default();
    calls.observe_provider_tool(
        None,
        br#"{"id":"one","tool":"bash","status":"running","input":{"command":"cat -v"}}"#,
    );
    set_open_tools_for_key(&a, calls.open_tools(), true);
    set_open_tools_for_key(&b, calls.open_tools(), true);
    // B returns before even the first look, leaving its process behind.
    set_open_tools_for_key(&b, None, false);
    drop(paused);
    for _ in 0..40 {
        if samples_for_key(&a).iter().any(|p| p.command == "cat") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(samples_for_key(&a).iter().any(|p| p.command == "cat"));
    std::thread::sleep(Duration::from_millis(1000));
    let later = crate::session::unix_epoch_ms() + QUIET_AFTER_MS + 60_000;
    let wrong = still_command_for_key(&a, 0, later);
    set_open_tools_for_key(&a, None, false);
    drop(provider.stdin.take());
    provider.wait().unwrap();
    assert!(
        wrong.as_ref().is_none_or(|asked| !asked.can_end),
        "shared domain reassigned B's child to A: {wrong:?}"
    );
}
