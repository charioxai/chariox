//! A command whose run was stopped ends although a process outside the run
//! still holds its output open, and that process is named (`output_end`).
use super::tests::collect;
use super::*;

const TIMEOUT_MS: u64 = 3000;

/// Starts `script` with a 3 s timeout; the PID it prints first.
async fn timed(service: &RoomExecService, cwd: &Path, script: &str) -> (String, u32) {
    let id = service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            cwd,
            &["/bin/sh".into(), "-c".into(), script.into()],
            None,
            None,
            false,
            0,
            Some(TIMEOUT_MS),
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
                exit: CommandExit::Signaled { .. }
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
