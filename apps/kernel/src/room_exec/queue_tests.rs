use super::*;

pub(crate) struct TempDir(PathBuf);
impl TempDir {
    pub(crate) fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "chariox-exec-queue-{:032x}",
            rand::random::<u128>()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn limited(memory: u64, disk: u64) -> RoomExecService {
    RoomExecService {
        inner: Arc::new(Inner {
            admission: LaunchAdmission::limited(memory, disk),
            ..Inner::default()
        }),
    }
}

pub(crate) async fn queued(service: &RoomExecService, id: &str) {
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

pub(crate) fn timed_held(
    service: &RoomExecService,
    cwd: &Path,
    script: &str,
    timeout_ms: u64,
) -> String {
    service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            cwd,
            &["/bin/sh".into(), "-c".into(), script.into()],
            None,
            None,
            None,
            false,
            0,
            Some(timeout_ms),
            None,
            None,
        )
        .unwrap()
}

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

#[tokio::test]
async fn command_deadline_expires_while_waiting_for_admission() {
    let directory = TempDir::new();
    let service = limited(0, u64::MAX / 2);
    let id = service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &["/bin/sh".into(), "-c".into(), "touch started".into()],
            None,
            None,
            None,
            false,
            0,
            Some(100),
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
        }
    );
    assert!(!directory.path().join("started").exists());
}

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
            if service
                .list("room")
                .iter()
                .any(|exec| exec.exec_id == id && exec.state == ExecState::Running)
            {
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
#[tokio::test]
async fn a_named_stdin_file_replaced_by_fifo_during_admission_does_not_hold_the_permit() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let directory = TempDir::new();
    let path = directory.path().join("input.bin");
    std::fs::write(&path, b"input").unwrap();
    let service = limited(0, u64::MAX / 2);
    let id = service
        .open_launch(
            "room",
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &["/bin/sh".into(), "-c".into(), "touch started".into()],
            None,
            None,
            None,
            false,
            0,
            Some(10_000),
            None,
            Some("input.bin"),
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
