use super::*;

pub struct TempDir(PathBuf);
impl Default for TempDir {
    fn default() -> Self {
        Self::new()
    }
}
impl TempDir {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "chariox-exec-queue-{:032x}",
            rand::random::<u128>()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn limited(memory: u64, disk: u64) -> RoomExecService {
    RoomExecService {
        inner: Arc::new(Inner {
            admission: LaunchAdmission::limited(memory, disk),
            ..Inner::default()
        }),
    }
}

pub async fn queued(service: &RoomExecService, id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !service
            .list("room")
            .iter()
            .any(|r| r.exec_id == id && matches!(r.state, ExecState::Queued { .. }))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

pub fn timed_held(service: &RoomExecService, cwd: &Path, script: &str, timeout_ms: u64) -> String {
    let command = vec!["/bin/sh".into(), "-c".into(), script.into()];
    service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            cwd,
            &command,
            &command,
            None,
            None,
            None,
            false,
            0,
            Some(timeout_ms),
            None,
            None,
            None,
        )
        .unwrap()
}

#[cfg(test)]
#[tokio::test]
async fn queue_has_no_side_effect_and_cancel_never_spawns() {
    let directory = TempDir::new();
    let marker = directory.path().join("marker");
    let service = limited(0, u64::MAX / 2);
    let id = tests::open(
        &service,
        &format!("printf executed > '{}'", marker.display()),
    );
    queued(&service, &id).await;
    assert!(!marker.exists(), "held intent has no user process");
    assert!(
        service.has_running_work(),
        "a queue cannot be reported idle"
    );
    service.cancel("room", &id).unwrap();
    let (_, _, result) = tests::collect(&service, &id).await;
    assert!(matches!(result, ExecOutcome::Failed { .. }));
    assert!(!marker.exists(), "cancelled before claim");
    assert!(!service.has_running_work());
}

#[cfg(test)]
#[tokio::test]
async fn command_deadline_expires_while_waiting_for_admission() {
    let directory = TempDir::new();
    let service = limited(0, u64::MAX / 2);
    let command = vec!["/bin/sh".into(), "-c".into(), "touch started".into()];
    let id = service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &command,
            &command,
            None,
            None,
            None,
            false,
            0,
            Some(100),
            None,
            None,
            None,
        )
        .unwrap();
    let (_, _, outcome) = tests::collect(&service, &id).await;
    assert_eq!(
        outcome,
        ExecOutcome::TimedOut {
            timeout_ms: 100,
            exit: CommandExit::NotStarted,
            phase: Some(ExecPhase::AdmissionWait),
        }
    );
    assert!(!directory.path().join("started").exists());
}

#[cfg(test)]
#[tokio::test]
async fn start_now_keeps_binary_input_offsets_streams_and_one_execution() {
    let directory = TempDir::new();
    let marker = directory.path().join("marker");
    // Only memory holds a command whose output volume no completed run has shown.
    let service = limited(0, u64::MAX / 2);
    let id = tests::open(
        &service,
        &format!(
            "printf x >> '{}'; cat; printf '\\377\\000err' >&2; exit 23",
            marker.display()
        ),
    );
    queued(&service, &id).await;
    let bytes: Vec<u8> = (0..=255).cycle().take(CHUNK_BYTES + 17).collect();
    for (index, chunk) in bytes.chunks(CHUNK_BYTES).enumerate() {
        let offset = (index * CHUNK_BYTES) as u64;
        let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
        assert_eq!(
            service.write("room", &id, offset, &encoded).unwrap(),
            offset + chunk.len() as u64
        );
        assert_eq!(
            service.write("room", &id, offset, &encoded).unwrap(),
            offset + chunk.len() as u64
        );
    }
    service
        .close_stdin("room", &id, bytes.len() as u64)
        .unwrap();
    service.start_now("room", &id).unwrap();
    let (stdout, stderr, result) = tests::collect(&service, &id).await;
    assert_eq!(stdout, bytes);
    assert_eq!(stderr, b"\xff\0err");
    assert_eq!(result, ExecOutcome::Exited { code: 23 });
    assert_eq!(std::fs::read(marker).unwrap(), b"x");
    assert!(service.start_now("room", &id).is_err());
}

#[cfg(test)]
#[tokio::test]
async fn auto_resume_reserves_capacity_before_the_next_command() {
    let service = limited(32 * 1024 * 1024, u64::MAX / 2);
    let first = tests::open(&service, "cat");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !service
            .list("room")
            .iter()
            .any(|r| r.exec_id == first && r.state == ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let second = tests::open(&service, "printf second");
    queued(&service, &second).await;
    service.close_stdin("room", &first, 0).unwrap();
    assert_eq!(
        tests::collect(&service, &first).await.2,
        ExecOutcome::Exited { code: 0 }
    );
    let (out, _, result) = tests::collect(&service, &second).await;
    assert_eq!(out, b"second");
    assert_eq!(result, ExecOutcome::Exited { code: 0 });
}

#[cfg(test)]
#[test]
fn concurrent_binary_admissions_cannot_overbook() {
    let admission = LaunchAdmission::limited(32 * 1024 * 1024, u64::MAX / 2);
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let handles = (0..2)
        .map(|index| {
            let admission = admission.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                let permit =
                    admission.reserve(&index.to_string(), &["cat".into()], Path::new("/"), false);
                barrier.wait();
                permit
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    barrier.wait();
    let results = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
}

#[cfg(test)]
#[tokio::test]
async fn job_admission_still_waits_for_managed_memory() {
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);
    let busy = service
        .inner
        .admission
        .reserve_with_memory(
            "busy-command",
            &["cat".into()],
            directory.path(),
            true,
            service.inner.admission.capacity(),
        )
        .unwrap();
    let id = service
        .open_job_as(
            "room",
            "owner",
            directory.path(),
            &["/bin/true".into()],
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
        )
        .unwrap();
    queued(&service, &id).await;
    drop(busy);
    let launched = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service.list("room").iter().any(|exec| {
                exec.exec_id == id && matches!(exec.state, ExecState::Running | ExecState::Finished)
            }) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let observed = service.list("room");
    service.close("room", &id).unwrap();
    assert!(
        launched.is_ok(),
        "releasing managed memory admits the queued job: {observed:?}"
    );
}

#[cfg(unix)]
#[cfg(test)]
#[tokio::test]
async fn a_named_stdin_file_replaced_by_fifo_during_admission_does_not_hold_the_permit() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let directory = TempDir::new();
    let path = directory.path().join("input.bin");
    std::fs::write(&path, b"input").unwrap();
    let service = limited(0, u64::MAX / 2);
    let command = vec!["/bin/sh".into(), "-c".into(), "touch started".into()];
    let id = service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &command,
            &command,
            None,
            None,
            None,
            false,
            0,
            Some(10_000),
            None,
            Some("input.bin"),
            None,
        )
        .unwrap();
    queued(&service, &id).await;
    std::fs::remove_file(&path).unwrap();
    let named = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(named.as_ptr(), 0o600) }, 0);
    service.start_now("room", &id).unwrap();
    let settled = tokio::time::timeout(Duration::from_secs(2), tests::collect(&service, &id)).await;
    if settled.is_err() {
        // Drain the old blocking implementation too: a RED must not strand a
        // spawn_blocking thread in runtime shutdown waiting for a FIFO writer.
        let writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path);
        let _ = service.cancel("room", &id);
        let _ = tokio::time::timeout(Duration::from_secs(2), tests::collect(&service, &id)).await;
        drop(writer);
    }
    let (_, _, outcome) =
        settled.expect("a substituted FIFO must not block admission or the deadline");
    assert!(
        matches!(outcome, ExecOutcome::Failed { ref message } if message.contains("regular file")),
        "{outcome:?}"
    );
    assert!(!directory.path().join("started").exists());
    assert!(
        !service.has_running_work(),
        "the rejected FD releases its permit"
    );
    service.close("room", &id).unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn start_now_runs_memory_held_exec_open_job_and_releases_reservation() {
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);
    let id = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                "echo started-523; echo done-523".into(),
            ],
            &crate::local::JobNeeds {
                memory_gib: Some(4096),
                cpus: None,
            },
            None,
            None,
            None,
        )
        .unwrap();
    queued(&service, &id).await;
    service.start_now("room", &id).unwrap();
    let settled = tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &id)).await;
    if settled.is_err() {
        let state = service
            .list("room")
            .into_iter()
            .find(|exec| exec.exec_id == id)
            .map(|exec| exec.state);
        let _ = service.close("room", &id);
        panic!("start_now left exec_open_job stuck without running its command: state={state:?}");
    }
    let (stdout, stderr, outcome) = settled.unwrap();
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(String::from_utf8_lossy(&stdout), "started-523\ndone-523\n");
    assert!(!service.has_running_work());
    service.close("room", &id).unwrap();

    // The 4096 GiB reservation must be released so a subsequent job fitting the 2 GiB pool runs.
    let second = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &["/bin/sh".into(), "-c".into(), "echo second-523".into()],
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            None,
            None,
        )
        .unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &second))
            .await
            .expect("second job must not stay blocked by the finished first job's reservation");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(String::from_utf8_lossy(&stdout), "second-523\n");
    service.close("room", &second).unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn start_now_preserves_written_job_environment_envelope() {
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);
    let command = vec![
        "/bin/sh".into(),
        "-c".into(),
        "printf '%s:%s' \"$SELECTED_523\" \"$CHARIOX_AGENT_WAKE_ID\"".into(),
    ];
    let id = service
        .open_enveloped_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &command,
            &crate::local::JobNeeds {
                memory_gib: Some(4096),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
            None,
            None,
        )
        .unwrap();
    queued(&service, &id).await;
    let envelope = serde_json::json!({
        "argv": command,
        "env": { "SELECTED_523": "from-envelope" },
        "job_id": "job-523-env"
    })
    .to_string()
        + "\n";
    let next = service
        .write(
            "room",
            &id,
            0,
            &base64::engine::general_purpose::STANDARD.encode(envelope.as_bytes()),
        )
        .unwrap();
    service.close_stdin("room", &id, next).unwrap();
    service.start_now("room", &id).unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &id))
            .await
            .expect("enveloped job must complete after start_now");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "from-envelope:job-523-env"
    );
    assert!(!service.has_running_work());
    service.close("room", &id).unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn start_now_and_read_before_envelope_write_do_not_close_enveloped_job_stdin() {
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);
    let command = vec![
        "/bin/sh".into(),
        "-c".into(),
        "printf '%s:%s' \"$SELECTED_523\" \"$CHARIOX_AGENT_WAKE_ID\"".into(),
    ];
    let wrapped = crate::jobs::wrap_command_for_wire(command.clone());

    // 1) Queued enveloped job: start_now arrives before offset-0 envelope write.
    let queued_id = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &wrapped,
            &crate::local::JobNeeds {
                memory_gib: Some(4096),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
        )
        .unwrap();
    queued(&service, &queued_id).await;
    assert!(service
        .list("room")
        .iter()
        .any(|exec| exec.exec_id == queued_id && exec.command == command));
    service.start_now("room", &queued_id).unwrap();
    let envelope = serde_json::json!({
        "argv": command,
        "env": { "SELECTED_523": "after-start-now" },
        "job_id": "job-523-after-start-now"
    })
    .to_string()
        + "\n";
    let next = service
        .write(
            "room",
            &queued_id,
            0,
            &base64::engine::general_purpose::STANDARD.encode(envelope.as_bytes()),
        )
        .expect("start_now must not close enveloped job stdin before offset-0 write");
    service.close_stdin("room", &queued_id, next).unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &queued_id))
            .await
            .expect("enveloped job must complete when envelope arrives after start_now");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "after-start-now:job-523-after-start-now"
    );
    service.close("room", &queued_id).unwrap();

    // 2) Immediate enveloped job: read arrives before offset-0 envelope write.
    let read_id = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &wrapped,
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
        )
        .unwrap();
    let _ = service
        .read("room", &read_id, 0, Duration::from_millis(50))
        .await
        .unwrap();
    let envelope = serde_json::json!({
        "argv": command,
        "env": { "SELECTED_523": "after-read" },
        "job_id": "job-523-after-read"
    })
    .to_string()
        + "\n";
    let next = service
        .write(
            "room",
            &read_id,
            0,
            &base64::engine::general_purpose::STANDARD.encode(envelope.as_bytes()),
        )
        .expect("read must not close enveloped job stdin before offset-0 write");
    service.close_stdin("room", &read_id, next).unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &read_id))
            .await
            .expect("enveloped job must complete when envelope arrives after read");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "after-read:job-523-after-read"
    );
    assert!(!service.has_running_work());
    service.close("room", &read_id).unwrap();

    // 3) Atomic local enveloped job: envelope is attached before exposing exec_id.
    let envelope = serde_json::json!({
        "argv": command,
        "env": { "SELECTED_523": "atomic-local" },
        "job_id": "job-523-atomic-local"
    })
    .to_string()
        + "\n";
    let atomic_id = service
        .open_enveloped_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &command,
            &crate::local::JobNeeds {
                memory_gib: Some(4096),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
            None,
            Some(envelope.into_bytes()),
        )
        .unwrap();
    queued(&service, &atomic_id).await;
    service.start_now("room", &atomic_id).unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &atomic_id))
            .await
            .expect("atomic local enveloped job must complete after start_now");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "atomic-local:job-523-atomic-local"
    );
    assert!(!service.has_running_work());
    service.close("room", &atomic_id).unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn direct_exec_open_job_immediate_and_auto_resumed_finish_without_read_or_stdin_close() {
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);

    // 1) Fits immediately in memory; poll only via list() without read() or close_stdin().
    let immediate = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                "echo direct-immediate".into(),
            ],
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            None,
            None,
        )
        .unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service
                .list("room")
                .iter()
                .any(|exec| exec.exec_id == immediate && exec.state == ExecState::Finished)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if finished.is_err() {
        let state = service.list("room");
        let _ = service.close("room", &immediate);
        panic!("immediate direct exec_open_job hung without read/stdin_close: {state:?}");
    }
    assert!(!service.has_running_work());
    let (stdout, stderr, outcome) = tests::collect(&service, &immediate).await;
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(String::from_utf8_lossy(&stdout), "direct-immediate\n");
    service.close("room", &immediate).unwrap();

    // 2) Queued behind busy memory, then auto-resumes without start_now/read/close_stdin.
    let busy = service
        .inner
        .admission
        .reserve_with_memory(
            "busy-command",
            &["cat".into()],
            directory.path(),
            true,
            service.inner.admission.capacity(),
        )
        .unwrap();
    let resumed = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                "echo direct-auto-resumed".into(),
            ],
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            None,
            None,
        )
        .unwrap();
    queued(&service, &resumed).await;
    drop(busy);
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if service
                .list("room")
                .iter()
                .any(|exec| exec.exec_id == resumed && exec.state == ExecState::Finished)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if finished.is_err() {
        let state = service.list("room");
        let _ = service.close("room", &resumed);
        panic!("auto-resumed direct exec_open_job hung without read/stdin_close: {state:?}");
    }
    assert!(!service.has_running_work());
    let (stdout, stderr, outcome) = tests::collect(&service, &resumed).await;
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert_eq!(String::from_utf8_lossy(&stdout), "direct-auto-resumed\n");
    service.close("room", &resumed).unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn row1283_direct_and_enveloped_jobs_get_dev_null_eof_instead_of_hanging_on_stdin() {
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);

    // 1) Direct ExecOpenJob running `grep foo` (reads stdin with no file argument) must get
    // immediate `/dev/null` EOF (exit 1) without any ExecStdinClose call.
    let direct_id = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &["grep".into(), "foo".into()],
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
        )
        .unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &direct_id))
            .await
            .expect("direct ExecOpenJob `grep foo` must get EOF instead of hanging on stdin");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 1 },
        "stderr={stderr:?}"
    );
    assert!(stdout.is_empty());
    service.close("room", &direct_id).unwrap();

    // 2) Enveloped job running `grep foo`: COMMAND_WRAPPER reads the envelope line, redirects
    // fd 0 to `/dev/null`, and execs `grep foo` — must get immediate EOF even without close_stdin.
    let command = vec!["grep".into(), "foo".into()];
    let env_id = service
        .open_enveloped_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &command,
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
            None,
            None,
        )
        .unwrap();
    let envelope = serde_json::json!({
        "argv": command,
        "env": {},
        "job_id": "job-row1283-eof"
    })
    .to_string()
        + "\n";
    let _ = service
        .write(
            "room",
            &env_id,
            0,
            &base64::engine::general_purpose::STANDARD.encode(envelope.as_bytes()),
        )
        .unwrap();
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(5), tests::collect(&service, &env_id))
            .await
            .expect("enveloped job `grep foo` must get /dev/null EOF even without close_stdin");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 1 },
        "stderr={stderr:?}"
    );
    assert!(stdout.is_empty());
    service.close("room", &env_id).unwrap();
}

#[cfg(test)]
#[tokio::test]
async fn row1866_a_job_from_a_machine_of_another_version_says_which_machine_to_update() {
    // The job start of the versions before 0.1.0, word for word.
    const OLDER_START: &str = r#"import json,os,sys
request=json.loads(sys.stdin.buffer.readline())
env={key:os.environ[key] for key in ('PATH','HOME','USER','LOGNAME','LANG','LC_ALL','LC_CTYPE','TZ','TMPDIR','CHARIOX_KERNEL_URL','CHARIOX_AGENT_CLI_TOKEN','CHARIOX_KERNEL_JOB','CHARIOX_CLI','CHARIOX_DAEMON_SOCKET') if key in os.environ}
env.update(request['env'])
if 'CHARIOX_SETUP_CLAIM' in os.environ:
    env['CHARIOX_SETUP_CLAIM']=os.environ['CHARIOX_SETUP_CLAIM']
env['CHARIOX_AGENT_WAKE_ID']=request['job_id']
os.execvpe(request['argv'][0],request['argv'],env)
"#;
    let directory = TempDir::new();
    let service = limited(2 * 1024 * 1024 * 1024, 1 << 40);
    let open = |command: &[String]| {
        service
            .open_job_as(
                "room",
                crate::session::DEFAULT_LOCAL_USER_ID,
                directory.path(),
                command,
                &crate::local::JobNeeds {
                    memory_gib: Some(1),
                    cpus: None,
                },
                None,
                Some("agent".into()),
                None,
            )
            .unwrap()
    };
    let command: Vec<String> = vec!["sh".into(), "-c".into(), "printf ran > ran".into()];
    let envelope = base64::engine::general_purpose::STANDARD.encode(
        serde_json::json!({ "argv": command, "env": {}, "job_id": "job-row1866" }).to_string()
            + "\n",
    );

    // 1) From an older machine: the answer names the reason, and the command never ran.
    let mut older = vec!["python3".into(), "-c".into(), OLDER_START.into()];
    older.extend(command.clone());
    let older_id = open(&older);
    let refused = service
        .write("room", &older_id, 0, &envelope)
        .expect_err("a job of another version cannot be fed");
    assert!(
        matches!(&refused, crate::error::DaemonError::MachineRequest { code, .. } if code == "exec_stdin_closed"),
        "{refused:?}"
    );
    let said = refused.to_string();
    assert!(
        said.contains("run different Chariox versions: update the older one"),
        "{said}"
    );
    assert!(!said.contains("start a new exec"), "{said}");
    let (_, _, outcome) =
        tokio::time::timeout(Duration::from_secs(10), tests::collect(&service, &older_id))
            .await
            .expect("the refused job ends by itself");
    assert!(
        matches!(outcome, ExecOutcome::Exited { code } if code != 0),
        "{outcome:?}"
    );
    assert!(!directory.path().join("ran").exists());
    service.close("room", &older_id).unwrap();

    // 2) From a machine of this version the job runs; input after its end of input is refused as before.
    let same_id = open(&crate::jobs::wrap_command_for_wire(command));
    let next = service.write("room", &same_id, 0, &envelope).unwrap();
    service.close_stdin("room", &same_id, next).unwrap();
    let late = service
        .write("room", &same_id, next, &envelope)
        .expect_err("closed input stays closed");
    assert!(late.to_string().contains("start a new exec"), "{late}");
    let (_, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(10), tests::collect(&service, &same_id))
            .await
            .expect("the job runs");
    assert_eq!(
        outcome,
        ExecOutcome::Exited { code: 0 },
        "stderr={stderr:?}"
    );
    assert!(directory.path().join("ran").exists());
    service.close("room", &same_id).unwrap();
}
