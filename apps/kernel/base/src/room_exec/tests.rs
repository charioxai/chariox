use super::*;

pub fn open(service: &RoomExecService, script: &str) -> String {
    service
        .open(
            "room",
            Path::new("/"),
            &[
                "/bin/bash".to_string(),
                "-c".to_string(),
                script.to_string(),
            ],
        )
        .unwrap()
}

pub async fn collect(service: &RoomExecService, id: &str) -> (Vec<u8>, Vec<u8>, ExecOutcome) {
    let mut cursor = 0;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    loop {
        let page = service
            .read("room", id, cursor, Duration::from_secs(5))
            .await
            .unwrap();
        for chunk in page.chunks {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap();
            match chunk.stream {
                ExecStream::Stdout => stdout.extend(bytes),
                ExecStream::Stderr => stderr.extend(bytes),
            }
        }
        cursor = page.next_cursor;
        if let Some(outcome) = page.outcome {
            return (stdout, stderr, outcome);
        }
    }
}

#[tokio::test]
async fn exec_binary_duplex_keeps_streams_and_exit_separate() {
    let service = RoomExecService::default();
    let id = open(&service, "cat; printf '\\377\\000err' >&2; exit 23");
    let bytes: Vec<u8> = (0..=255).cycle().take(CHUNK_BYTES * 2 + 17).collect();
    let sending = async {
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
    };
    let (_, (stdout, stderr, outcome)) = tokio::join!(sending, collect(&service, &id));
    assert_eq!(stdout, bytes);
    assert_eq!(stderr, b"\xff\0err");
    assert_eq!(outcome, ExecOutcome::Exited { code: 23 });
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_early_output_and_interactive_input_are_not_staged() {
    let service = RoomExecService::default();
    let id = open(
        &service,
        "printf 'ready\\n'; while read -r line; do printf 'reply:%s\\n' \"$line\"; done",
    );
    let page = service
        .read("room", &id, 0, Duration::from_secs(2))
        .await
        .unwrap();
    assert!(page.outcome.is_none());
    let data = page
        .chunks
        .iter()
        .flat_map(|chunk| {
            base64::engine::general_purpose::STANDARD
                .decode(&chunk.data_base64)
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(data, b"ready\n");
    let mut cursor = page.next_cursor;
    for (offset, line) in [(0, "one\n"), (4, "two\n")] {
        service
            .write(
                "room",
                &id,
                offset,
                &base64::engine::general_purpose::STANDARD.encode(line),
            )
            .unwrap();
        let page = service
            .read("room", &id, cursor, Duration::from_secs(2))
            .await
            .unwrap();
        assert!(page.outcome.is_none());
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&page.chunks[0].data_base64)
                .unwrap(),
            format!("reply:{line}").as_bytes()
        );
        cursor = page.next_cursor;
    }
    service.close_stdin("room", &id, 8).unwrap();
    loop {
        let page = service
            .read("room", &id, cursor, Duration::from_secs(2))
            .await
            .unwrap();
        cursor = page.next_cursor;
        if let Some(outcome) = page.outcome {
            assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
            break;
        }
    }
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_slow_reader_keeps_output_below_the_shared_byte_ceiling() {
    let service = RoomExecService::default();
    let id = open(&service, "head -c 4194304 /dev/zero");
    let record = service.record("room", &id).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let retained = loop {
        let retained = record.output.lock().unwrap().retained_bytes();
        if retained > 0 {
            break retained;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "exec output did not begin buffering"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(retained > 0 && retained <= buffer::OUTPUT_BYTES);
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(10), collect(&service, &id))
            .await
            .unwrap();
    assert_eq!(stdout.len(), 4194304);
    assert!(stdout.iter().all(|byte| *byte == 0));
    assert!(stderr.is_empty());
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_cancel_settles_even_with_full_output_and_blocked_stdin() {
    let service = RoomExecService::default();
    let id = open(&service, "head -c 8388608 /dev/zero; sleep 60");
    let encoded = base64::engine::general_purpose::STANDARD.encode(vec![0; CHUNK_BYTES]);
    let mut offset = 0;
    let mut saw_busy = false;
    for _ in 0..20 {
        match service.write("room", &id, offset, &encoded) {
            Ok(next) => offset = next,
            Err(DaemonError::MachineRequest { code, .. }) if code == "exec_input_busy" => {
                saw_busy = true;
                break;
            }
            other => panic!("unexpected input result: {other:?}"),
        }
    }
    assert!(saw_busy, "stdin admission must be bounded");
    tokio::time::sleep(Duration::from_millis(100)).await;
    service.cancel("room", &id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let (_, _, outcome) = tokio::time::timeout(Duration::from_secs(5), collect(&service, &id))
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ExecOutcome::Failed {
            message: "command canceled before its output ended; the stream is incomplete".into(),
        }
    );
    assert!(!service.has_running_work());
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_refuses_cross_room_ids_and_conflicting_offsets() {
    let service = RoomExecService::default();
    let id = open(&service, "cat");
    assert!(service
        .read("other-room", &id, 0, Duration::ZERO)
        .await
        .is_err());
    assert!(service.write("other-room", &id, 0, "YQ==").is_err());
    assert!(service.cancel("other-room", &id).is_err());
    assert!(service.close("other-room", &id).is_err());
    assert!(service.write("room", &id, 4, "YQ==").is_err());
    assert_eq!(service.write("room", &id, 0, "YQ==").unwrap(), 1);
    assert!(service.write("room", &id, 0, "Yg==").is_err());
    assert!(service.close_stdin("room", &id, 0).is_err());
    service.close_stdin("room", &id, 1).unwrap();
    service.close_stdin("room", &id, 1).unwrap();
    assert!(service.write("room", &id, 1, "Yg==").is_err());
    let (out, _, _) = collect(&service, &id).await;
    assert_eq!(out, b"a");
    service.close("room", &id).unwrap();
}

#[test]
fn exec_cursor_replay_is_exact_until_acknowledged_and_never_skips() {
    let mut output = buffer::Output::default();
    output.push(ExecStream::Stdout, b"hello");
    let page = output.page(0).unwrap();
    assert_eq!(output.page(0).unwrap(), page);
    assert!(output.page(2).is_err());
    assert!(output.page(1).unwrap().chunks.is_empty());
    assert!(output.page(0).is_err());
    assert_eq!(output.retained_bytes(), 0);
}

#[tokio::test]
async fn exec_real_signal_exit_is_preserved() {
    let service = RoomExecService::default();
    let id = open(&service, "kill -TERM $$");
    let (_, _, outcome) = collect(&service, &id).await;
    assert_eq!(outcome, ExecOutcome::Signaled { signal: 15 });
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn exec_room_end_cancels_the_whole_owned_process_tree() {
    let service = RoomExecService::default();
    let id = open(&service, "sleep 60 & printf '%s\\n' $!; wait");
    let page = service
        .read("room", &id, 0, Duration::from_secs(2))
        .await
        .unwrap();
    let bytes = page
        .chunks
        .iter()
        .flat_map(|chunk| {
            base64::engine::general_purpose::STANDARD
                .decode(&chunk.data_base64)
                .unwrap()
        })
        .collect::<Vec<_>>();
    let pid: u32 = String::from_utf8(bytes).unwrap().trim().parse().unwrap();
    assert!(pid > 1);
    service.end_session("room");
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(service.read("room", &id, 0, Duration::ZERO).await.is_err());
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        assert!(
            stat.rsplit_once(')')
                .unwrap()
                .1
                .trim_start()
                .starts_with('Z'),
            "owned descendant must be exited"
        );
    }
}

// A job that leaves the command's tree (its own session, its parent gone) before anything
// looked at the tree is still the command's: cleanup owns it from the spawn, not from a snapshot.
// The second command's launcher exits at once, so it is usually gone before ownership is
// captured and its environment cannot name the claim.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn exec_cleanup_ends_a_job_that_left_the_tree_before_any_snapshot() {
    for script in [
        "(setsid sh -c 'echo $$; exec sleep 60' &) ; sleep 0.3; wait",
        "(setsid sh -c 'echo $$; exec sleep 60' &)",
    ] {
        ends_with_its_command(script).await;
    }
}

/// Row 514: a command that exits while a process it started still runs says, on stderr, that the
/// process was ended with it; a command that leaves nothing running says nothing.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn exec_says_when_it_ends_what_the_command_left_running() {
    let service = RoomExecService::default();
    let id = open(&service, "sleep 600 & echo started");
    let (stdout, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(20), collect(&service, &id))
            .await
            .expect("the command ends when its leader exits, not after the sleeper");
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    assert_eq!(String::from_utf8_lossy(&stdout).trim(), "started");
    let stderr = String::from_utf8_lossy(&stderr);
    assert!(
        stderr.contains("left 1 process it started still running; it was ended with it"),
        "{stderr}"
    );
    assert!(stderr.contains("chariox exec --detach"), "{stderr}");

    let quiet = open(&service, "echo alone");
    let (_, stderr, outcome) = collect(&service, &quiet).await;
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    assert!(stderr.is_empty(), "{}", String::from_utf8_lossy(&stderr));
}

#[cfg(target_os = "linux")]
async fn ends_with_its_command(script: &str) {
    let service = RoomExecService::default();
    let id = open(&service, script);
    let page = service
        .read("room", &id, 0, Duration::from_secs(5))
        .await
        .unwrap();
    let bytes = page
        .chunks
        .iter()
        .flat_map(|chunk| {
            base64::engine::general_purpose::STANDARD
                .decode(&chunk.data_base64)
                .unwrap()
        })
        .collect::<Vec<_>>();
    let pid: u32 = String::from_utf8(bytes).unwrap().trim().parse().unwrap();
    assert!(pid > 1);
    service.end_session("room");
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
    let ended = stat.as_ref().map_or(true, |stat| {
        stat.rsplit_once(')')
            .unwrap()
            .1
            .trim_start()
            .starts_with('Z')
    });
    // The test may have failed first: never leave the sleeper running.
    // SAFETY: a PID this test just read from its own child's output.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    assert!(
        ended,
        "the detached job must be ended with its command: {stat:?}"
    );
}

#[tokio::test]
async fn job_admission_output_pressure_finishes_with_an_explicit_loss_marker() {
    let service = RoomExecService::default();
    let directory = crate::test_support::TestWorktree::new("exec-output-pressure");
    let marker = directory.path().join("exited");
    let id = open(
        &service,
        &format!("head -c 17825792 /dev/zero; : > '{}'", marker.display()),
    );
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while !marker.exists() || service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if ended.is_err() {
        service.close("room", &id).unwrap();
        panic!("unread output must not park a completed command");
    }
    let (stdout, stderr, outcome) = collect(&service, &id).await;
    service.close("room", &id).unwrap();
    assert!(stdout.len() <= 16 * 1024 * 1024);
    assert!(String::from_utf8_lossy(&stderr).contains("Older unread command output was dropped"));
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
}

async fn abandoned_reader_expires(script: &str) -> ExecOutcome {
    let service = RoomExecService::default();
    let id = open(&service, script);
    let record = service.record("room", &id).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(service.has_running_work());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(301)).await;
    // Let real OS child reaping run on wall time after the lease expires.
    tokio::time::resume();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let gone = service.record("room", &id).is_err();
    let idle = !service.has_running_work();
    // Clean up even on the unfixed implementation.
    service.end_session("room");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        gone,
        "abandoned {script} still occupies a record after five minutes"
    );
    assert!(idle, "abandoned {script} still counts as managed work");
    let outcome = record.output.lock().unwrap().outcome.clone().unwrap();
    outcome
}

#[tokio::test]
async fn exec_abandoned_stdin_reader_expires_and_releases_managed_work() {
    abandoned_reader_expires("cat").await;
}

#[tokio::test]
async fn exec_abandoned_output_reader_expires_and_releases_managed_work() {
    // Keep the producer alive explicitly: unread output no longer backpressures a finished command.
    let outcome = abandoned_reader_expires("head -c 8388608 /dev/zero; sleep 3600").await;
    assert_eq!(
        outcome,
        ExecOutcome::Failed {
            message: "command expired before its output ended; the stream is incomplete".into(),
        }
    );
}

#[tokio::test]
async fn exec_list_is_room_scoped_and_reports_retained_finished_output() {
    let service = RoomExecService::default();
    let id = open(&service, "printf abc");
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(service.list("other-room").is_empty());
    let rows = service.list("room");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].exec_id, id);
    assert_eq!(rows[0].state, ExecState::Finished);
    assert_eq!(rows[0].buffered_bytes, 3);
    let (stdout, _, outcome) = collect(&service, &id).await;
    assert_eq!(stdout, b"abc");
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    service.close("room", &id).unwrap();
    assert!(service.list("room").is_empty());
}

#[tokio::test]
async fn exec_reads_renew_the_lease_but_listing_does_not() {
    let service = RoomExecService::default();
    let id = open(&service, "cat");
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(299)).await;
    service.read("room", &id, 0, Duration::ZERO).await.unwrap();
    tokio::time::advance(Duration::from_secs(299)).await;
    assert_eq!(service.list("room").len(), 1, "read renewed the lease");
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(service.list("room").is_empty(), "listing did not renew it");
}

#[tokio::test]
async fn exec_old_long_poll_completion_does_not_extend_an_abandoned_reader() {
    let service = RoomExecService::default();
    let id = open(&service, "cat");
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(299)).await;
    let reader = service.clone();
    let exec_id = id.clone();
    let reading = tokio::spawn(async move {
        reader
            .read("room", &exec_id, 0, Duration::from_secs(240))
            .await
            .unwrap()
    });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(240)).await;
    assert!(reading.await.unwrap().outcome.is_none());
    assert_eq!(service.list("room").len(), 1);
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        while service.has_running_work() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(service.list("room").is_empty());
}

#[tokio::test(start_paused = true)]
async fn offload_job_reader_grace_is_ten_minutes_and_normal_exec_stays_five() {
    let directory = crate::test_support::TestWorktree::new("offload-job-reader-grace");
    let service = super::queue_tests::limited(0, u64::MAX / 2);
    let normal = service
        .open("room", directory.path(), &["/bin/true".into()])
        .unwrap();
    let job = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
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
    super::queue_tests::queued(&service, &normal).await;
    super::queue_tests::queued(&service, &job).await;
    tokio::time::advance(Duration::from_secs(301)).await;
    tokio::task::yield_now().await;
    assert!(!service
        .list("room")
        .iter()
        .any(|record| record.exec_id == normal));
    assert!(service
        .list("room")
        .iter()
        .any(|record| record.exec_id == job));
    tokio::time::advance(Duration::from_secs(300)).await;
    tokio::task::yield_now().await;
    assert!(!service
        .list("room")
        .iter()
        .any(|record| record.exec_id == job));
}

#[tokio::test]
async fn offload_job_declared_memory_queues_before_creating_a_process() {
    let directory = crate::test_support::TestWorktree::new("offload-job-minimum-memory");
    let marker = directory.path().join("started");
    let service = super::queue_tests::limited(512 * 1024 * 1024, u64::MAX / 2);
    let id = service
        .open_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                format!("touch '{}'", marker.display()),
            ],
            &crate::local::JobNeeds {
                memory_gib: Some(1),
                cpus: None,
            },
            None,
            Some("agent".into()),
            None,
        )
        .unwrap();
    super::queue_tests::queued(&service, &id).await;
    let queued = service
        .list("room")
        .into_iter()
        .find(|record| record.exec_id == id)
        .unwrap();
    assert!(
        matches!(queued.state, ExecState::Queued { wait } if wait.need_bytes == 1024 * 1024 * 1024)
    );
    assert!(!marker.exists());
    service.cancel("room", &id).unwrap();
    let (_, _, outcome) = collect(&service, &id).await;
    assert!(matches!(outcome, ExecOutcome::Failed { .. }));
    assert!(!marker.exists());
}

/// The pool stops a command it sees growing; one that already holds its memory
/// at the first sample only waits, so the memory arrives over several samples.
const GROWING_PAST_THE_POOL: &str = "import time\nx = []\nfor _ in range(16):\n    x.append(bytearray(32 * 1024 * 1024))\n    time.sleep(0.2)\ntime.sleep(30)";

#[tokio::test]
async fn offload_job_memory_stop_retains_typed_reason_after_process_and_pipes_settle() {
    let directory = crate::test_support::TestWorktree::new("offload-job-memory-outcome");
    let service = super::queue_tests::limited(96 * 1024 * 1024, u64::MAX / 2);
    let id = service
        .open_enveloped_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &["python3".into(), "-c".into(), GROWING_PAST_THE_POOL.into()],
            &crate::local::JobNeeds::default(),
            None,
            Some("agent".into()),
            None,
            None,
            None,
        )
        .unwrap();
    let input = serde_json::json!({"argv":["python3", "-c", GROWING_PAST_THE_POOL], "env":{}, "job_id":"job-memory-outcome"}).to_string() + "\n";
    let offset = service
        .write(
            "room",
            &id,
            0,
            &base64::engine::general_purpose::STANDARD.encode(input.as_bytes()),
        )
        .unwrap();
    service.close_stdin("room", &id, offset).unwrap();
    let (_, _, outcome) = tokio::time::timeout(Duration::from_secs(15), collect(&service, &id))
        .await
        .expect("the command grew past the pool and was never stopped for memory");
    assert!(
        matches!(outcome, ExecOutcome::MemoryLimit { limit_bytes } if limit_bytes > 0),
        "{outcome:?}"
    );
    assert!(!service.has_running_work());
    service.close("room", &id).unwrap();
}

/// Limits the command's own domain (a `process-*` leaf the kernel made) to 128 MiB, then
/// allocates 512 MiB: the memory controller, not the kernel's pool, kills it.
fn memory_controller_kill(after: &str) -> String {
    format!(
        "cg=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup); \
         case \"$cg\" in */process-*) ;; *) echo \"no command domain: $cg\"; exit 3;; esac; \
         unit=$(dirname $cg); \
         echo 0 > $unit/memory.swap.max; echo 134217728 > $unit/memory.max; {after}"
    )
}

async fn killed_by_the_memory_controller(after: &str) -> (String, ExecOutcome) {
    let service = RoomExecService::default();
    let id = open(&service, &memory_controller_kill(after));
    let (_, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(20), collect(&service, &id))
            .await
            .unwrap();
    service.close("room", &id).unwrap();
    (String::from_utf8_lossy(&stderr).into_owned(), outcome)
}

#[tokio::test]
#[ignore = "sets memory.max on a cgroup unit: run with --ignored inside a throwaway delegated cgroup"]
async fn a_command_the_memory_controller_killed_ends_as_memory_limit_with_the_reason() {
    let (stderr, outcome) = killed_by_the_memory_controller(
        "exec python3 -c 'x=bytearray(512*1024*1024); print(len(x))'",
    )
    .await;
    assert!(
        matches!(outcome, ExecOutcome::MemoryLimit { limit_bytes } if limit_bytes > 0 && limit_bytes <= 134217728),
        "{outcome:?} {stderr}"
    );
    assert!(stderr.contains("killed: out of memory"), "{stderr}");
}

#[tokio::test]
#[ignore = "sets memory.max on a cgroup unit: run with --ignored inside a throwaway delegated cgroup"]
async fn a_command_that_fails_after_the_memory_controller_killed_its_child_ends_as_memory_limit() {
    let (stderr, outcome) = killed_by_the_memory_controller(
        "python3 -c 'x=bytearray(512*1024*1024); print(len(x))'; exit 101",
    )
    .await;
    assert!(
        matches!(outcome, ExecOutcome::MemoryLimit { .. }),
        "{outcome:?} {stderr}"
    );
    assert!(stderr.contains("killed: out of memory"), "{stderr}");
}

#[tokio::test]
async fn a_signalled_command_names_the_signal() {
    let service = RoomExecService::default();
    let id = open(&service, "kill -TERM $$");
    let (_, stderr, outcome) =
        tokio::time::timeout(Duration::from_secs(10), collect(&service, &id))
            .await
            .unwrap();
    assert!(
        matches!(outcome, ExecOutcome::Signaled { signal: 15 }),
        "{outcome:?}"
    );
    assert!(String::from_utf8_lossy(&stderr).contains("killed by signal 15 (SIGTERM)"));
    service.close("room", &id).unwrap();
}

#[tokio::test]
async fn offload_exec_close_stdin_after_fast_exit_still_drains_outcome() {
    let service = RoomExecService::default();
    let id = open(&service, "sleep 0.1; printf done; exit 7");
    tokio::time::timeout(Duration::from_secs(5), async {
        while service
            .list("room")
            .iter()
            .all(|row| row.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    // Hold cleanup after the real child's stdin receiver closes, before finish
    // removes its sender. This is the same interval a remote close can arrive in.
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        crate::runtime::process_resources::with_registry_held(|| {
            held_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
        });
    });
    held_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let record = service.record("room", &id).unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if record
                .input
                .lock()
                .unwrap()
                .sender
                .as_ref()
                .is_some_and(|sender| sender.is_closed())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let closed = service.close_stdin("room", &id, 0);
    holder.join().unwrap();
    assert_eq!(closed.unwrap(), 0);
    let (stdout, stderr, outcome) = collect(&service, &id).await;
    assert_eq!(stdout, b"done");
    assert!(stderr.is_empty());
    assert_eq!(outcome, ExecOutcome::Exited { code: 7 });
    service.close("room", &id).unwrap();
}

/// Whether `pid` exited and is still unreaped, and whether it is reaped.
#[cfg(target_os = "linux")]
fn unreaped_and_reaped(pid: u32) -> (bool, bool) {
    let state = std::fs::read(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            let end = stat.iter().rposition(|byte| *byte == b')')?;
            stat.get(end + 2).copied()
        });
    (state == Some(b'Z'), state.is_none())
}

#[cfg(target_os = "macos")]
fn unreaped_and_reaped(pid: u32) -> (bool, bool) {
    match crate::runtime::containment::process(pid) {
        Ok(found) => (found.exited, false),
        Err(error) => (false, error.raw_os_error() == Some(libc::ESRCH)),
    }
}

/// The parent of `pid`, while it runs.
#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    std::str::from_utf8(&stat[end + 1..])
        .ok()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    crate::runtime::containment::process(pid)
        .ok()
        .map(|found| found.parent)
}

/// The command's leader, the kernel's own child: `pid` or the ancestor of it
/// this test process started (a job's wrapper may stand between them).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn leader_of(mut pid: u32) -> u32 {
    while let Some(parent) = parent_of(pid).filter(|parent| *parent != std::process::id()) {
        assert!(parent > 1, "{pid} is not a descendant of this test");
        pid = parent;
    }
    pid
}

/// From here the run of `leader` cannot be read (Linux: its cgroup; macOS:
/// the process table), as with a descriptor shortage; the returned call
/// makes it readable again.
#[cfg(target_os = "linux")]
fn run_unreadable(leader: u32) -> impl FnOnce() {
    let path = cgroup_of(leader);
    crate::runtime::process_resources::Run::reads_fail_at_for_test(&path, usize::MAX);
    move || crate::runtime::process_resources::Run::reads_fail_at_for_test(&path, 0)
}

/// The cgroup `pid` runs in.
#[cfg(target_os = "linux")]
fn cgroup_of(pid: u32) -> std::path::PathBuf {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let relative = cgroup.lines().find_map(|line| line.strip_prefix("0::"));
    Path::new("/sys/fs/cgroup").join(relative.unwrap().trim_start_matches('/'))
}

#[cfg(target_os = "macos")]
fn run_unreadable(leader: u32) -> impl FnOnce() {
    let start = crate::runtime::containment::process(leader).unwrap().start;
    let census = &crate::runtime::containment::CENSUS_FAILS;
    census.lock().unwrap().insert(start, usize::MAX);
    move || {
        census.lock().unwrap().insert(start, 0);
    }
}

/// Reads the command `id` until its result (bounded): `printed` gets each
/// line of its stdout that is a PID, with the line's index, as it comes.
/// Returns those PIDs in order.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn pids_until_result(
    service: &RoomExecService,
    id: &str,
    mut printed: impl FnMut(usize, u32),
) -> Vec<u32> {
    let mut cursor = 0;
    let mut stdout = Vec::new();
    let mut pids = Vec::new();
    let mut outcome = None;
    // Bounded: a result that never comes fails here, never hangs the run.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while outcome.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "no result within a minute; stdout: {:?}",
            String::from_utf8_lossy(&stdout)
        );
        let page = service
            .read("room", id, cursor, Duration::from_secs(5))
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
        outcome = page.outcome;
        let text = String::from_utf8_lossy(&stdout).into_owned();
        // Only whole lines: a PID may come in two chunks.
        for line in text.split_inclusive('\n').skip(pids.len()) {
            let Some(pid) = line
                .strip_suffix('\n')
                .and_then(|pid| pid.trim().parse().ok())
            else {
                break;
            };
            printed(pids.len(), pid);
            pids.push(pid);
        }
    }
    pids
}

/// The command `id` prints its shell's PID, waits for `go`, leaves a job
/// (printing its PID; on macOS in a group of its own) and exits. Its run
/// cannot be read from before `go` until after its result: the result
/// still comes, but its end is pending. Returns the leader, the job and
/// the call that makes the run readable again.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn result_while_unreadable(
    service: &RoomExecService,
    id: &str,
    go: &Path,
) -> (u32, Option<u32>, impl FnOnce()) {
    let mut run = None;
    let pids = pids_until_result(service, id, |line, pid| {
        if line == 0 {
            let leader = leader_of(pid);
            run = Some((leader, run_unreadable(leader)));
            std::fs::write(go, b"").unwrap();
        }
    })
    .await;
    let (leader, readable) = run.expect("the command printed its PID");
    (leader, pids.get(1).copied(), readable)
}

/// Kills the job a test's command left, if it still runs; whether it ran.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn job_ran(job: Option<u32>) -> bool {
    let ran = job.is_some_and(|job| crate::test_support::process_alive(job as i32));
    if let Some(job) = job {
        // SAFETY: the positive PID of the job this test started; never a group.
        unsafe { libc::kill(job as i32, libc::SIGKILL) };
    }
    ran
}

/// After `result_while_unreadable`: the leader is not reaped then. Once the
/// run can be read again, the run's watch finishes the end and only then
/// reaps the leader; the job is gone.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn leader_stays_unreaped_until_its_run_ends(service: &RoomExecService, id: &str, go: &Path) {
    let (leader, job, readable) = result_while_unreadable(service, id, go).await;
    let (unreaped, _) = unreaped_and_reaped(leader);
    readable();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !unreaped_and_reaped(leader).1 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (_, reaped) = unreaped_and_reaped(leader);
    let job_ran = job_ran(job);
    assert!(job.is_some(), "the command printed no job");
    assert!(
        unreaped,
        "the leader was reaped while its run's end was still pending"
    );
    assert!(
        reaped,
        "the run's watch did not reap the leader once its end was over"
    );
    assert!(!job_ran, "a job the command left outlived its run's end");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn leaving_a_job(go: &Path) -> String {
    // On macOS the job leads a group of its own: only the leader's session
    // still names it once the leader's group is signalled.
    let job = if cfg!(target_os = "macos") {
        "/usr/bin/perl -e 'setpgrp(0, 0); sleep 307'"
    } else {
        "sleep 307"
    };
    format!(
        "echo $$; while [ ! -e '{}' ]; do sleep 0.05; done; {job} & echo $!; exit 0",
        go.display()
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_command_whose_run_cannot_be_read_past_its_wait_keeps_its_leader_unreaped_until_the_run_ends(
) {
    let directory = crate::test_support::TestWorktree::new("exec-end-outlasts-wait");
    let go = directory.path().join("go");
    let service = RoomExecService::default();
    let id = open(&service, &leaving_a_job(&go));
    leader_stays_unreaped_until_its_run_ends(&service, &id, &go).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_offloaded_job_whose_run_cannot_be_read_past_its_wait_keeps_its_leader_unreaped_until_the_run_ends(
) {
    let directory = crate::test_support::TestWorktree::new("job-end-outlasts-wait");
    let go = directory.path().join("go");
    let service = RoomExecService::default();
    let id = service
        .open_enveloped_job_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            directory.path(),
            &["/bin/bash".into(), "-c".into(), leaving_a_job(&go)],
            &crate::local::JobNeeds::default(),
            None,
            Some("agent".into()),
            None,
            None,
            None,
        )
        .unwrap();
    // The job's wrapper reads what to run from its stdin, then execs it.
    let request = serde_json::json!({
        "argv": ["/bin/bash", "-c", leaving_a_job(&go)],
        "env": {},
        "job_id": "job-end-outlasts-wait",
    })
    .to_string()
        + "\n";
    let offset = service
        .write(
            "room",
            &id,
            0,
            &base64::engine::general_purpose::STANDARD.encode(request.as_bytes()),
        )
        .unwrap();
    service.close_stdin("room", &id, offset).unwrap();
    leader_stays_unreaped_until_its_run_ends(&service, &id, &go).await;
}

/// The command prints its shell's PID, waits for `go`, leaves a job (on
/// macOS in a group of its own) and prints its PID, waits for `go2`, and
/// exits.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn leaving_a_job_on_cue(go: &Path, go2: &Path) -> String {
    let job = if cfg!(target_os = "macos") {
        "/usr/bin/perl -e 'setpgrp(0, 0); sleep 307'"
    } else {
        "sleep 307"
    };
    format!(
        "echo $$; while [ ! -e '{}' ]; do sleep 0.05; done; {job} & echo $!; \
         while [ ! -e '{}' ]; do sleep 0.05; done; exit 0",
        go.display(),
        go2.display()
    )
}

/// Reads the command `id` (`leaving_a_job_on_cue`) until its result. Its run
/// cannot be read from before `go` (the sampler reads the run's members: it
/// cannot see the job either), and on Linux the job sleeps where no signal
/// is taken: no end gets past it. Returns the leader, the job and the call
/// that makes the run readable and the job endable again.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn result_with_the_job_held(
    service: &RoomExecService,
    id: &str,
    go: &Path,
    go2: &Path,
) -> (u32, Option<u32>, impl FnOnce()) {
    let mut run = None;
    let pids = pids_until_result(service, id, |line, pid| match line {
        0 => {
            let leader = leader_of(pid);
            run = Some((leader, run_unreadable(leader)));
            std::fs::write(go, b"").unwrap();
        }
        1 => {
            #[cfg(target_os = "linux")]
            crate::runtime::process_resources::Run::withhold_kill_for_test(pid, true);
            std::fs::write(go2, b"").unwrap();
        }
        _ => {}
    })
    .await;
    let (leader, readable) = run.expect("the command printed its PID");
    let job = pids.get(1).copied();
    let release = move || {
        readable();
        #[cfg(target_os = "linux")]
        if let Some(job) = job {
            crate::runtime::process_resources::Run::withhold_kill_for_test(job, false);
        }
    };
    (leader, job, release)
}

/// A table the watch cannot use stops it on its next tick. The job sleeps on
/// past any one-off cleanup attempt that might follow (a second).
#[cfg(target_os = "linux")]
async fn stop_the_watch(leader: u32) {
    crate::runtime::process_resources::table_fails_for_test(leader, Some(libc::EINVAL));
    tokio::time::sleep(Duration::from_secs(2)).await;
    crate::runtime::process_resources::table_fails_for_test(leader, None);
}

/// The kernel's maintenance passes (`step_pending_ends`), until `leader` is
/// reaped (bounded); whether it is.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn maintenance_reaps(leader: u32) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !unreaped_and_reaped(leader).1 && std::time::Instant::now() < deadline {
        tokio::task::spawn_blocking(crate::runtime::process_resources::step_pending_ends)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    unreaped_and_reaped(leader).1
}

/// Whether this is the test process of its own that the reload case `case`
/// runs in: a hot reload's simulated exec (`replace_program_for_test`) takes
/// every pending run of its process and forgets it, as the exec does, which
/// no other test may share. In the calling process the case runs there,
/// bounded, and has passed once this returns false.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn in_a_process_of_its_own(case: &str) -> bool {
    use wait_timeout::ChildExt;
    let env = crate::hot_reload::OWN_PROCESS_FOR_TEST;
    if std::env::var_os(env).is_some_and(|running| running == case) {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            &format!("room_exec::tests::{case}"),
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(env, case)
        .spawn()
        .unwrap();
    let status = child.wait_timeout(Duration::from_secs(180)).unwrap();
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(
        status.is_some_and(|status| status.success()),
        "the reload case failed in its own test process (its output is above): {status:?}"
    );
    false
}

/// A hot reload after the command's result, while its run still cannot be
/// read and no end gets past its job (on macOS the job leads a group of its
/// own): the replacement keeps the leader unreaped and hands the run over.
/// Once the run can be read in the next program, its maintenance passes end
/// the job and reap the leader.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_reload_hands_a_pending_end_to_the_next_program_which_finishes_it_once_its_run_can_be_read(
) {
    if in_a_process_of_its_own(
        "a_reload_hands_a_pending_end_to_the_next_program_which_finishes_it_once_its_run_can_be_read",
    ) {
        a_reload_with_a_pending_end(|_| {}).await;
    }
}

/// As above, and the next program's first open of the handed-over run fails
/// (short of descriptors): the run is no empty one. It stays with its
/// unreaped leader, a later pass opens it, and the job ends.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_handed_over_run_the_next_program_cannot_open_at_first_still_ends_with_its_job() {
    if in_a_process_of_its_own(
        "a_handed_over_run_the_next_program_cannot_open_at_first_still_ends_with_its_job",
    ) {
        a_reload_with_a_pending_end(|job| {
            crate::runtime::process_resources::Run::opens_fail_at_for_test(&cgroup_of(job), 1);
        })
        .await;
    }
}

/// The reload case: `before` gets the job right before the replacement.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn a_reload_with_a_pending_end(before: impl FnOnce(u32)) {
    let directory = crate::test_support::TestWorktree::new("exec-end-pending-reload");
    let (go, go2) = (directory.path().join("go"), directory.path().join("go2"));
    let service = RoomExecService::default();
    let id = open(&service, &leaving_a_job_on_cue(&go, &go2));
    let (leader, job, release) = result_with_the_job_held(&service, &id, &go, &go2).await;
    let pending = unreaped_and_reaped(leader).0;
    before(job.expect("the command printed no job"));
    tokio::task::spawn_blocking(move || crate::hot_reload::replace_program_for_test(&[leader]))
        .await
        .unwrap();
    let kept = unreaped_and_reaped(leader).0;
    let outlived_reload = job.is_some_and(|job| crate::test_support::process_alive(job as i32));
    release();
    let reaped = maintenance_reaps(leader).await;
    let job_ran = job_ran(job);
    assert!(job.is_some(), "the command printed no job");
    assert!(pending, "the leader was reaped before the reload");
    assert!(
        kept && outlived_reload,
        "the replacement did not leave the run's end pending"
    );
    assert!(
        !job_ran,
        "a job the command left outlived the next program's end of its run"
    );
    assert!(
        reaped,
        "the next program did not reap the leader once its end was over"
    );
}

/// The run's watch stops on a sampling error while the run's end is
/// pending. Once the job can be ended, the next Stop of the command's owner
/// ends it and reaps the leader. Linux only: on macOS the sampler finds the
/// job by its marker, and a watch stopped by a sampling error ends what it
/// found.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_pending_end_whose_watch_stopped_still_ends_with_the_next_stop() {
    let directory = crate::test_support::TestWorktree::new("exec-end-pending-watch-gone");
    let (go, go2) = (directory.path().join("go"), directory.path().join("go2"));
    let service = RoomExecService::default();
    let id = open(&service, &leaving_a_job_on_cue(&go, &go2));
    let (leader, job, release) = result_with_the_job_held(&service, &id, &go, &go2).await;
    let pending = unreaped_and_reaped(leader).0;
    stop_the_watch(leader).await;
    let kept = unreaped_and_reaped(leader).0;
    release();
    let owner = crate::runtime::process_resources::SessionProcessOwner::Terminal(id.clone());
    tokio::task::spawn_blocking(move || {
        crate::runtime::process_resources::stop_released(Some("room"), Some(&owner));
    })
    .await
    .unwrap();
    let (_, reaped) = unreaped_and_reaped(leader);
    let job_ran = job_ran(job);
    assert!(job.is_some(), "the command printed no job");
    assert!(pending, "the leader was reaped before its watch stopped");
    assert!(
        kept,
        "the leader was reaped with its run's end pending once its watch stopped"
    );
    assert!(!job_ran, "a job the command left outlived the next Stop");
    assert!(
        reaped,
        "the next Stop did not reap the leader once its end was over"
    );
}

/// The command's owner is deleted while its run's end is pending and its
/// watch has stopped, and the run still cannot be read: the teardown
/// returns with the end not over. Once the run can be read, the kernel's
/// maintenance passes alone end the job and reap the leader: no Stop and no
/// kernel-wide cleanup follows. On macOS the watch stays (one stopped by a
/// sampling error ends what it found itself).
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_pending_end_outlives_its_deleted_owner_and_stopped_watch_and_ends_once_its_run_can_be_read(
) {
    let directory = crate::test_support::TestWorktree::new("exec-end-pending-owner-deleted");
    let (go, go2) = (directory.path().join("go"), directory.path().join("go2"));
    let service = RoomExecService::default();
    let id = open(&service, &leaving_a_job_on_cue(&go, &go2));
    let (leader, job, release) = result_with_the_job_held(&service, &id, &go, &go2).await;
    #[cfg(target_os = "linux")]
    stop_the_watch(leader).await;
    let owner = crate::runtime::process_resources::SessionProcessOwner::Terminal(id.clone());
    tokio::task::spawn_blocking(move || {
        crate::runtime::process_resources::end_owner(Some("room"), Some(&owner));
    })
    .await
    .unwrap();
    let kept = unreaped_and_reaped(leader).0;
    let outlived_teardown = job.is_some_and(|job| crate::test_support::process_alive(job as i32));
    release();
    let reaped = maintenance_reaps(leader).await;
    let job_ran = job_ran(job);
    assert!(job.is_some(), "the command printed no job");
    assert!(
        kept && outlived_teardown,
        "the owner's teardown was over before the run could be read"
    );
    assert!(
        !job_ran,
        "a job the deleted owner's command left outlived the maintenance passes"
    );
    assert!(
        reaped,
        "the maintenance passes did not reap the leader once its end was over"
    );
}

#[tokio::test]
async fn a_closed_exec_leaves_no_detached_job_running() {
    let root = std::env::temp_dir().join(format!("exec-detached-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let pid_file = root.join("exec.pid");
    let service = RoomExecService::default();
    let id = open(
        &service,
        &format!(
            // The command ends only once the job has detached itself: what is still in the
            // command's own group at its end is ended with it.
            "nohup {} </dev/null >/dev/null 2>&1 & while [ ! -s '{}' ]; do sleep 0.05; done",
            crate::test_support::detached_job(&format!("'{}'", pid_file.display()), 8897),
            pid_file.display(),
        ),
    );
    let (_, _, outcome) = collect(&service, &id).await;
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    let read_pid = || {
        std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while read_pid().is_none() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pid = read_pid().expect("the detached job started");
    service.close("room", &id).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let alive = crate::test_support::process_alive(pid);
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    std::fs::remove_dir_all(&root).ok();
    assert!(!alive, "a detached job outlived its closed exec");
}

#[tokio::test]
async fn job_admission_many_finished_unread_commands_share_one_output_byte_bound() {
    let service = RoomExecService::default();
    let ids: Vec<_> = (0..40)
        .map(|_| open(&service, "head -c 524288 /dev/zero"))
        .collect();
    tokio::time::timeout(Duration::from_secs(30), async {
        while service
            .list("room")
            .iter()
            .any(|exec| exec.state != ExecState::Finished)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let retained: usize = service
        .list("room")
        .iter()
        .map(|exec| exec.buffered_bytes)
        .sum();
    let next = service.open_as(
        "room",
        "owner",
        Path::new("/"),
        &["/bin/true".into()],
        None,
        None,
    );
    let mut marked = false;
    for id in &ids {
        let (_, stderr, outcome) = collect(&service, id).await;
        marked |=
            String::from_utf8_lossy(&stderr).contains("Older unread command output was dropped");
        assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
        service.close("room", id).unwrap();
    }
    if let Ok(id) = &next {
        service.close("room", id).unwrap();
    }
    assert!(next.is_ok(), "retained output must not refuse a launch");
    assert!(
        retained <= 16 * 1024 * 1024,
        "shared retained output was {retained} bytes"
    );
    assert!(marked, "dropped unread output must be explicit");
}

#[tokio::test]
async fn job_admission_ordinary_commands_have_no_count_limit() {
    let service = RoomExecService::default();
    let mut ids = Vec::new();
    let mut refusal = None;
    for _ in 0..80 {
        match service.open_as(
            "room",
            "owner",
            Path::new("/"),
            &["/bin/true".into()],
            None,
            None,
        ) {
            Ok(id) => ids.push(id),
            Err(error) => {
                refusal = Some(error.to_string());
                break;
            }
        }
    }
    for id in &ids {
        service.close("room", id).unwrap();
    }
    assert!(
        refusal.is_none(),
        "launch refused at {}: {refusal:?}",
        ids.len()
    );
    assert_eq!(ids.len(), 80);
}

#[tokio::test]
async fn exec_accepts_157_arguments_and_preserves_order() {
    let service = RoomExecService::default();
    let mut argv = vec!["/bin/echo".to_owned()];
    argv.extend((1..=156).map(|i| format!("arg-{i:03}")));
    assert_eq!(argv.len(), 157);
    let id = service
        .open_as("room", "owner", Path::new("/"), &argv, None, None)
        .expect("157-argument exec must be accepted");
    let (stdout, stderr, outcome) = collect(&service, &id).await;
    service.close("room", &id).unwrap();
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    assert!(stderr.is_empty());
    let words: Vec<&str> = std::str::from_utf8(&stdout)
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(words.len(), 156);
    assert_eq!(words.first().copied(), Some("arg-001"));
    assert_eq!(words.last().copied(), Some("arg-156"));
}

#[tokio::test]
async fn exec_accepts_174_wrapped_arguments() {
    let service = RoomExecService::default();
    let mut argv = vec!["/usr/bin/env".to_owned()];
    argv.extend((0..16).map(|i| format!("R1111_WRAP_{i}=1")));
    argv.push("/bin/echo".to_owned());
    argv.extend((1..=156).map(|i| format!("filter_{i:03}")));
    assert_eq!(argv.len(), 174);
    let id = service
        .open_as("room", "owner", Path::new("/"), &argv, None, None)
        .expect("174-argument wrapped exec must be accepted");
    let (stdout, _, outcome) = collect(&service, &id).await;
    service.close("room", &id).unwrap();
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    let words: Vec<&str> = std::str::from_utf8(&stdout)
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(words.len(), 156);
    assert_eq!(words.first().copied(), Some("filter_001"));
    assert_eq!(words.last().copied(), Some("filter_156"));
}

#[tokio::test]
async fn exec_enforces_transport_total_bytes_and_arg_count_bounds() {
    let service = RoomExecService::default();

    // 70 args of 4000 bytes each = 280_000 bytes (> 256 KiB total transport bound)
    // must be rejected even though arg count (71) is well below MAX_COMMAND_ARGS (4096)
    // and each arg is <= 4096 bytes.
    let mut too_many_bytes = vec!["/bin/true".to_owned()];
    too_many_bytes.extend((0..70).map(|_| "x".repeat(4000)));
    let err = service
        .open_as("room", "owner", Path::new("/"), &too_many_bytes, None, None)
        .expect_err("argv exceeding 256 KiB total must be rejected");
    assert!(
        matches!(
            &err,
            crate::DaemonError::MachineRequest { code, message }
                if code == "exec_invalid" && message.contains("262144")
        ),
        "expected exec_invalid naming 262144-byte limit, got: {err}"
    );

    // 4097 args must still be rejected with exec_invalid.
    let mut too_many_args = vec!["/bin/true".to_owned()];
    too_many_args.extend((0..4096).map(|_| "a".to_owned()));
    let err = service
        .open_as("room", "owner", Path::new("/"), &too_many_args, None, None)
        .expect_err("argv exceeding 4096 args must be rejected");
    assert!(
        matches!(
            &err,
            crate::DaemonError::MachineRequest { code, .. } if code == "exec_invalid"
        ),
        "expected exec_invalid for >4096 args, got: {err}"
    );
}
