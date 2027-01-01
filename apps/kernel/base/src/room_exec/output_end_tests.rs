//! A command whose run was stopped ends although a process outside the run
//! still holds its output open, and that process is named (`output_end`).
use super::tests::collect;
use super::*;

const TIMEOUT_MS: u64 = 3000;

/// Starts `script` with a 3 s timeout; the PID it prints first.
async fn timed(service: &RoomExecService, cwd: &Path, script: &str) -> (String, u32) {
    let argv = ["/bin/sh".into(), "-c".into(), script.into()];
    let id = service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            cwd,
            &argv,
            &argv,
            None,
            None,
            None,
            false,
            0,
            Some(TIMEOUT_MS),
            None,
            None,
            None,
        )
        .unwrap();
    let mut stdout = Vec::new();
    let mut cursor = 0;
    while !stdout.contains(&b'\n') {
        let page = service
            .read("room", &id, cursor, Duration::from_secs(5))
            .await
            .unwrap();
        for chunk in page.chunks {
            if chunk.stream == ExecStream::Stdout {
                stdout.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(chunk.data_base64)
                        .unwrap(),
                );
            }
        }
        cursor = page.next_cursor;
    }
    let pid = String::from_utf8(stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    (id, pid)
}

/// Waits for the stopped command's outcome, at most 20 s after it started.
async fn stopped(service: &RoomExecService, id: &str) -> Option<(String, ExecOutcome)> {
    let (_, stderr, outcome) = tokio::time::timeout(Duration::from_secs(20), collect(service, id))
        .await
        .ok()?;
    Some((String::from_utf8_lossy(&stderr).into_owned(), outcome))
}

fn assert_stopped_and_named(ended: Option<(String, ExecOutcome)>, holder: u32) {
    let (stderr, outcome) =
        ended.expect("the stopped run must end although a process outside it holds its output");
    assert!(
        matches!(
            outcome,
            ExecOutcome::TimedOut {
                timeout_ms: TIMEOUT_MS,
                exit: CommandExit::Signaled { .. },
                phase: Some(ExecPhase::Running),
            }
        ),
        "{outcome:?}"
    );
    assert!(
        stderr.contains(&format!("held open by pid {holder} (outside the run")),
        "the holder must be named: {stderr}"
    );
}

/// A helper this test starts outside the run (its cgroup and group) is
/// handed the command's stdout: opening the pipe through /proc gives it a
/// write end of its own.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stopped_command_ends_although_a_process_outside_its_run_holds_its_output() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (id, leader) = timed(&service, directory.path(), "echo $$; exec sleep 300").await;
    let pipe = std::fs::OpenOptions::new()
        .write(true)
        .open(format!("/proc/{leader}/fd/1"))
        .unwrap();
    let mut holder = std::process::Command::new("/bin/sleep")
        .arg("300")
        .stdin(std::process::Stdio::null())
        .stdout(pipe)
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ended = stopped(&service, &id).await;
    let _ = holder.kill();
    let _ = holder.wait();
    assert_stopped_and_named(ended, holder.id());
    service.close("room", &id).unwrap();
}

/// A child that calls setsid leaves the run's group, so the stop does not
/// reach it (the stated macOS limit), and it still holds the stdout it
/// inherited.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_stopped_command_ends_although_its_setsid_child_holds_its_output() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (id, escaped) = timed(
        &service,
        directory.path(),
        "/usr/bin/perl -MPOSIX -e 'POSIX::setsid(); $|=1; print \"$$\\n\"; sleep 300' & wait",
    )
    .await;
    let ended = stopped(&service, &id).await;
    // SAFETY: the positive PID the test's own command printed; never a group.
    unsafe { libc::kill(escaped as i32, libc::SIGKILL) };
    assert_stopped_and_named(ended, escaped);
    service.close("room", &id).unwrap();
}

/// A member of the run's group that left its cgroup is no longer stopped
/// with the run, yet the holder search sees it in the run's group. Its pipe
/// still ends after the grace.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stopped_command_ends_although_a_member_that_left_its_run_holds_its_output() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (id, member) = timed(&service, directory.path(), "sleep 300 & echo $!; wait").await;
    let own = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let own = own
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap();
    std::fs::write(
        format!("/sys/fs/cgroup{}/cgroup.procs", own.trim()),
        member.to_string(),
    )
    .unwrap();
    let ended = stopped(&service, &id).await;
    // SAFETY: the positive PID the test's own command printed; never a group.
    unsafe { libc::kill(member as i32, libc::SIGKILL) };
    let (stderr, outcome) =
        ended.expect("the stopped run must end although a member that left it holds its output");
    assert!(
        matches!(
            outcome,
            ExecOutcome::TimedOut {
                timeout_ms: TIMEOUT_MS,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert!(
        stderr.contains(&format!(
            "held open by pid {member} (in the run's process group)"
        )),
        "the holder must be named: {stderr}"
    );
    service.close("room", &id).unwrap();
}

/// A job a hot reload handed over, as the previous program left it: the
/// leader of its own session, still this process's unreaped child, with
/// stdout and stderr read through pipes. The PID of the member it started
/// in its group. With `exited`, the leader has exited before the handover.
// The restored job's supervisor reaps the leader by its PID, as after a reload.
#[allow(clippy::zombie_processes)]
fn reloaded(
    service: &RoomExecService,
    cwd: &Path,
    id: &str,
    script: &str,
    exited: bool,
) -> (u32, u32) {
    use std::io::Read as _;
    use std::os::fd::{IntoRawFd as _, OwnedFd};
    use std::os::unix::process::CommandExt as _;
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })
    };
    let mut leader = command.spawn().unwrap();
    let mut stdout = leader.stdout.take().unwrap();
    let mut line = Vec::new();
    let mut byte = [0u8];
    while byte[0] != b'\n' {
        stdout.read_exact(&mut byte).unwrap();
        line.push(byte[0]);
    }
    let member = String::from_utf8(line).unwrap().trim().parse().unwrap();
    while exited && !super::process::exited_pid(leader.id()).unwrap() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let stdout = OwnedFd::from(stdout).into_raw_fd();
    let stderr = OwnedFd::from(leader.stderr.take().unwrap()).into_raw_fd();
    restore(
        service,
        cwd,
        id,
        script,
        serde_json::json!({
            "child": {"Running": {
                "witness": crate::runtime::owned_process_signals::ProcessWitness::launched(leader.id()),
                "domain": format!("reload-{id}"),
                "cgroup": null,
                "memory_stop": null,
            }},
            "stdout": stdout,
            "stderr": stderr,
        }),
    );
    (leader.id(), member)
}

fn restore(
    service: &RoomExecService,
    cwd: &Path,
    id: &str,
    script: &str,
    streams: serde_json::Value,
) {
    let handover = serde_json::from_value(serde_json::json!({
        "intent": {
            "exec_id": id,
            "session_id": "room",
            "owner_user_id": crate::session::DEFAULT_LOCAL_USER_ID,
            "acting_agent": null,
            "cwd": cwd,
            "command": ["/bin/sh", "-c", script],
            "timeout_ms": null,
        },
        "streams": streams,
        "cancel": null,
    }))
    .unwrap();
    let buffer = serde_json::from_value(serde_json::json!({
        "chunks": [], "cursor": 0, "acknowledged": 0, "issued": 0, "dropped_through": 0, "outcome": null,
    }))
    .unwrap();
    service.restore_job(handover, buffer).unwrap();
}

/// Order (a): the job's leader ends before the process-resource watch ever
/// looks at its processes (here the leader exited with SIGKILL before
/// restore, since `ProcessDomain::watch` starts its sampler thread before
/// `restore_job` returns). Without a run of its own nothing ends the group
/// member, so the job still ends with its own outcome after the grace and
/// names the member.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_reloaded_job_ends_although_a_member_of_its_group_holds_its_output() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (_leader, member) = reloaded(
        &service,
        directory.path(),
        "reloaded-member",
        "sleep 300 & echo $!; kill -9 $$",
        true,
    );
    let ended = stopped(&service, "reloaded-member").await;
    // SAFETY: the positive PID the test's own command printed; never a group.
    unsafe { libc::kill(member as i32, libc::SIGKILL) };
    let (stderr, outcome) =
        ended.expect("the reloaded job must end although a member of its group holds its output");
    assert_eq!(outcome, ExecOutcome::Signaled { signal: 9 });
    assert!(
        stderr.contains(&format!(
            "held open by pid {member} (in the run's process group)"
        )),
        "the holder must be named: {stderr}"
    );
    service.close("room", "reloaded-member").unwrap();
}

/// Order (b): after a reload, the process-resource watch has observed the
/// group member before the leader ends. When the leader ends, dropping the
/// adopted `ProcessDomain` terminates the observed member with the run, so
/// the job ends at once with its own outcome and names no holder.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_reloaded_job_ends_its_observed_group_member_and_finishes_at_once() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (leader, member) = reloaded(
        &service,
        directory.path(),
        "reloaded-member-seen",
        "sleep 300 & echo $!; wait",
        false,
    );
    let seen_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !crate::runtime::process_resources::samples_for_key("reload-reloaded-member-seen")
        .iter()
        .any(|sample| sample.pid == member)
    {
        assert!(
            std::time::Instant::now() < seen_deadline,
            "the process-resource watch never observed group member {member}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // SAFETY: the positive PID of the test's own child; never a group.
    unsafe { libc::kill(leader as i32, libc::SIGKILL) };
    let ended = stopped(&service, "reloaded-member-seen").await;
    let member_gone_deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut member_gone = false;
    while std::time::Instant::now() < member_gone_deadline {
        let gone = match std::fs::read_to_string(format!("/proc/{member}/stat")) {
            Err(_) => true,
            Ok(stat) => stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with("Z ")),
        };
        if gone {
            member_gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // SAFETY: fallback cleanup of the positive PID the test's own command printed.
    unsafe { libc::kill(member as i32, libc::SIGKILL) };
    let (stderr, outcome) =
        ended.expect("the reloaded job must end with its observed group member");
    assert_eq!(outcome, ExecOutcome::Signaled { signal: 9 });
    assert!(
        member_gone,
        "the observed group member {member} must end with the run"
    );
    assert!(
        !stderr.contains("held open by"),
        "an ended member must not be named as holding output open: {stderr}"
    );
    service.close("room", "reloaded-member-seen").unwrap();
}

/// A pipe no child of another test inherits (close-on-exec): a child spawned
/// while the test runs (the tests run in parallel) would keep the read end
/// open past the output's end, as the macOS drill saw.
fn close_on_exec_pipe() -> (std::os::fd::OwnedFd, std::io::PipeWriter) {
    let (read, write) = std::io::pipe().unwrap();
    (read.into(), write)
}

/// The holder search runs off the job's completion path: when it cannot
/// start (every blocking thread busy), the job still ends with its own
/// outcome and the bytes it left, and the holder is unknown. The queued
/// search is cancelled with the output's end: its copy of the pipe is closed,
/// so the writer sees the read end close while the pool is still busy.
#[test]
fn a_reloaded_job_ends_with_its_outcome_while_the_holder_search_cannot_run() {
    use std::io::Write as _;
    use std::os::fd::IntoRawFd as _;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let (started, busy) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let blocker = runtime.spawn_blocking(move || {
        started.send(()).unwrap();
        let _ = released.recv();
    });
    busy.recv().unwrap();
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (read, mut write) = close_on_exec_pipe();
    write.write_all(b"before the reload\n").unwrap();
    let ended = runtime.block_on(async {
        restore(
            &service,
            directory.path(),
            "search-blocked",
            "true",
            serde_json::json!({
                "child": {"Ended": {
                    "outcome": ExecOutcome::Exited { code: 3 },
                    "oom": null,
                }},
                "stdout": read.into_raw_fd(),
                "stderr": null,
            }),
        );
        tokio::time::timeout(Duration::from_secs(20), collect(&service, "search-blocked"))
            .await
            .ok()
    });
    let read_end_closed = runtime.block_on(async {
        for _ in 0..200 {
            match write.write(b"x") {
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return true,
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        false
    });
    drop(write);
    release.send(()).unwrap();
    runtime.block_on(blocker).unwrap();
    let (stdout, stderr, outcome) =
        ended.expect("the job must end although its holder search cannot run");
    assert_eq!(outcome, ExecOutcome::Exited { code: 3 });
    assert_eq!(stdout, b"before the reload\n");
    assert!(
        String::from_utf8_lossy(&stderr)
            .contains("held open by a process this kernel cannot see (unknown)"),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    assert!(
        read_end_closed,
        "a queued holder search kept the ended output's pipe open"
    );
    service.close("room", "search-blocked").unwrap();
}

/// A holder search already running when the output ends holds no copy of
/// the pipe, only its identity: an outside writer sees the read end close
/// with the output's end while the search still runs.
#[test]
fn a_running_holder_search_keeps_no_copy_of_the_pipe_past_the_outputs_end() {
    use std::io::Write as _;
    use std::os::fd::{AsFd as _, IntoRawFd as _};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (read, mut write) = close_on_exec_pipe();
    let (started, running) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    *super::pipe_holders::HOLD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((
        super::pipe_holders::identity(read.as_fd()).unwrap(),
        started,
        released,
    ));
    write.write_all(b"before the reload\n").unwrap();
    let ended = runtime.block_on(async {
        restore(
            &service,
            directory.path(),
            "search-running",
            "true",
            serde_json::json!({
                "child": {"Ended": {
                    "outcome": ExecOutcome::Exited { code: 3 },
                    "oom": null,
                }},
                "stdout": read.into_raw_fd(),
                "stderr": null,
            }),
        );
        tokio::time::timeout(Duration::from_secs(20), collect(&service, "search-running"))
            .await
            .ok()
    });
    let search_ran = running.try_recv().is_ok();
    let read_end_closed = runtime.block_on(async {
        for _ in 0..200 {
            match write.write(b"x") {
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return true,
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        false
    });
    drop(write);
    let _ = release.send(());
    super::pipe_holders::HOLD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let (stdout, _, outcome) = ended.expect("the job must end while its holder search runs");
    assert!(
        search_ran,
        "the holder search was not running across the output's end"
    );
    assert_eq!(outcome, ExecOutcome::Exited { code: 3 });
    assert_eq!(stdout, b"before the reload\n");
    assert!(
        read_end_closed,
        "a running holder search kept the ended output's pipe open"
    );
    service.close("room", "search-running").unwrap();
}

/// After a reload, cancelling a job ends its whole group at once: the
/// adopted job carries its group, recorded from the leader this program
/// inherited unreaped.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_cancelled_reloaded_job_ends_its_group() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (_, member) = reloaded(
        &service,
        directory.path(),
        "reloaded-cancel",
        "sleep 300 & echo $!; wait",
        false,
    );
    service.cancel("room", "reloaded-cancel").unwrap();
    let (_, _, outcome) =
        tokio::time::timeout(Duration::from_secs(3), collect(&service, "reloaded-cancel"))
            .await
            .expect("the cancelled job must end at once, its leader with its group");
    assert!(
        matches!(outcome, ExecOutcome::Signaled { signal: 9 }),
        "{outcome:?}"
    );
    assert!(
        gone(member).await,
        "the member of the job's group must end with it"
    );
    service.close("room", "reloaded-cancel").unwrap();
}

/// A leader that exited while the reload ran is still unreaped, so its
/// group is still known: what it left there ends with the job.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_job_whose_leader_exited_during_the_reload_ends_its_group() {
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let script = "sleep 300 & echo $!; exit 4";
    let (_, member) = reloaded(&service, directory.path(), "reloaded-exited", script, true);
    let ended = stopped(&service, "reloaded-exited").await;
    let alive = !gone(member).await;
    // SAFETY: the positive PID the test's own command printed; never a group.
    unsafe { libc::kill(member as i32, libc::SIGKILL) };
    let (_, outcome) = ended.expect("the job must end with its leader");
    assert_eq!(outcome, ExecOutcome::Exited { code: 4 });
    assert!(!alive, "the member of the job's group must end with it");
    service.close("room", "reloaded-exited").unwrap();
}

/// Whether `pid` is gone within 5 s.
#[cfg(target_os = "macos")]
async fn gone(pid: u32) -> bool {
    for _ in 0..200 {
        // SAFETY: signal 0 only checks that the positive PID exists.
        if unsafe { libc::kill(pid as i32, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

/// Row 2775: whose words started a job is written down for the next program and read there. A job
/// of an older kernel says nothing about it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_reloaded_job_still_says_whose_words_started_it() {
    let started_by = |for_a_guest: Option<bool>| {
        let mut intent = serde_json::json!({
            "exec_id": "exec-1",
            "session_id": "room",
            "owner_user_id": crate::session::DEFAULT_LOCAL_USER_ID,
            "acting_agent": "helper-a",
            "agent_run_id": "run-1",
            "cwd": "/",
            "command": ["/bin/true"],
            "timeout_ms": null,
            // Of a newer kernel: a kernel that does not know a field reads the job all the same.
            "something_newer": true,
        });
        if let Some(for_a_guest) = for_a_guest {
            intent["for_a_guest"] = for_a_guest.into();
        }
        intent
    };
    for stored in [None, Some(false), Some(true)] {
        let read: LaunchIntent = serde_json::from_value(started_by(stored)).unwrap();
        assert_eq!(read.for_a_guest, stored);
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(
            written.get("for_a_guest").and_then(|value| value.as_bool()),
            stored
        );
        assert_eq!(written.get("for_a_guest").is_some(), stored.is_some());
    }

    // `restore` writes the job as an older kernel left it, without the word.
    let directory = super::queue_tests::TempDir::new();
    let service = RoomExecService::default();
    let (leader, member) = reloaded(
        &service,
        directory.path(),
        "reloaded-start",
        "sleep 300 & echo $!; wait",
        false,
    );
    let read = service
        .running_job("reloaded-start")
        .map(|job| job.for_a_guest);
    for pid in [leader, member] {
        // SAFETY: the positive PIDs of the test's own processes; never a group.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    assert_eq!(read, Some(None));
    stopped(&service, "reloaded-start")
        .await
        .expect("the job ends");
    service.close("room", "reloaded-start").unwrap();
}
