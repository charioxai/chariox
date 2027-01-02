//! Row 2616 (tracker #1562): a store with 20,000 finished wake-ups and 14,000 finished jobs
//! must not burn more kernel CPU per minute than an empty store (+10% max), at rest or with
//! one working agent, and must never delete finished history.
#![cfg(unix)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use rusqlite::{params, Connection};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::Message;

#[path = "support/real_kernel.rs"]
mod real_kernel;
use real_kernel::{connect, create_session, request};

const FINISHED_WAKES: usize = 20_000;
const FINISHED_JOBS: usize = 14_000;
const MAX_CPU_RATIO: f64 = 1.10;

fn phase_duration() -> Duration {
    let secs = std::env::var("CHARIOX_ROW2616_PHASE_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(65);
    Duration::from_secs(secs)
}

fn proc_cpu_seconds(pid: u32) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .expect("read /proc/<pid>/stat for kernel process");
    let rparen = stat.rfind(')').expect("comm closing paren in /proc stat");
    let fields: Vec<&str> = stat[rparen + 2..].split_whitespace().collect();
    // After ") ", field index 11 is utime (field 14 overall) and 12 is stime (field 15 overall).
    let utime: u64 = fields[11].parse().expect("parse utime");
    let stime: u64 = fields[12].parse().expect("parse stime");
    // SAFETY: sysconf(_SC_CLK_TCK) is a standard POSIX query with no memory side effects.
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    assert!(ticks_per_sec > 0, "positive _SC_CLK_TCK");
    (utime + stime) as f64 / ticks_per_sec as f64
}

fn locate_state_db(home_chariox: &Path) -> PathBuf {
    for candidate in [
        home_chariox.join("state/kernel.db"),
        home_chariox.join("state/state.db"),
        home_chariox.join("kernel-state/state.db"),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }
    let kernels_dir = home_chariox.join("kernels");
    if let Ok(entries) = std::fs::read_dir(&kernels_dir) {
        for entry in entries.flatten() {
            let db = entry.path().join("state.db");
            if db.is_file() {
                return db;
            }
        }
    }
    panic!(
        "could not locate durable state db under {}",
        home_chariox.display()
    );
}

fn modified_ns(path: &Path) -> String {
    std::fs::metadata(path)
        .expect("job body metadata")
        .modified()
        .expect("job body mtime")
        .duration_since(UNIX_EPOCH)
        .expect("mtime after epoch")
        .as_nanos()
        .to_string()
}

fn seed_finished_history(
    home_chariox: &Path,
    project: &Path,
    room_id: &str,
    agent_id: &str,
) -> (PathBuf, PathBuf, PathBuf) {
    let db_path = locate_state_db(home_chariox);
    let state_root = db_path
        .parent()
        .expect("state db parent directory")
        .to_path_buf();

    // Seed 20,000 finished wakes + 20,000 delivered wake receipts in SQLite.
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64;
    let old_base_ms = now_ms.saturating_sub(3 * 86_400_000);
    let mut conn = Connection::open(&db_path).expect("open kernel state db");
    let tx = conn.transaction().expect("begin seed transaction");
    {
        let mut wake_stmt = tx
            .prepare(
                "INSERT INTO agent_wakes(id,task_id,room_id,agent_id,payload) VALUES(?1,?2,?3,?4,?5)",
            )
            .expect("prepare agent_wakes insert");
        let mut receipt_stmt = tx
            .prepare("INSERT INTO agent_wake_receipts(wake_id,sequence,payload) VALUES(?1,?2,?3)")
            .expect("prepare agent_wake_receipts insert");
        for i in 0..FINISHED_WAKES {
            let wake_id = format!("wake-hist-{i:06}");
            let task_id = format!("task-hist-{i:06}");
            let wake_room = if i < 2_000 {
                room_id.to_string()
            } else {
                format!("room-hist-{:03}", i % 40)
            };
            let wake_agent = if i < 2_000 {
                agent_id.to_string()
            } else {
                format!("agent-hist-{:03}", i % 80)
            };
            let ts = old_base_ms + (i as u64) * 1_000;
            let seq = (i as u64) + 1;
            let wake_payload = json!({
                "id": wake_id,
                "task_id": task_id,
                "room_id": wake_room,
                "agent_id": wake_agent,
                "registration_id": format!("reg-hist-{i:06}"),
                "kind": "timer",
                "label": format!("historical-wake-{i:06}"),
                "state": "fired",
                "created_at_ms": ts,
                "verified_at_ms": ts + 10,
                "next_due_ms": null,
                "interval_ms": null,
                "command": [],
                "match_text": null,
                "matched_at_ms": null,
                "pid": null,
                "exit_code": null,
                "summary": "Historical timer wake completed cleanly",
                "detail": {},
                "fire_count": 1,
                "missed_fires": 0,
                "last_fired_at_ms": ts + 1_000,
                "last_sequence": seq,
                "last_delivery": "handled",
                "last_delivered_at_ms": ts + 1_200,
                "last_acknowledged_at_ms": ts + 1_500,
                "alerted_sequence": null
            })
            .to_string();
            wake_stmt
                .execute(params![
                    wake_id,
                    task_id,
                    wake_room,
                    wake_agent,
                    wake_payload
                ])
                .expect("insert finished wake");
            let receipt_payload = json!({
                "wake_id": wake_id,
                "sequence": seq,
                "fired_at_ms": ts + 1_000,
                "delivered_at_ms": ts + 1_200,
                "turn_started_at_ms": ts + 1_200,
                "acknowledged_at_ms": ts + 1_500,
                "delivery": "handled",
                "alerted": false
            })
            .to_string();
            receipt_stmt
                .execute(params![wake_id, seq as i64, receipt_payload])
                .expect("insert delivered wake receipt");
        }
    }
    tx.commit().expect("commit seeded wakes and receipts");

    // Seed 14,000 finished jobs (full record + summary header) in the Room.
    let jobs_dir = state_root.join("jobs");
    let room_hash = format!("{:x}", Sha256::digest(room_id.as_bytes()));
    let summary_dir = jobs_dir.join("summaries").join(&room_hash).join(agent_id);
    std::fs::create_dir_all(&summary_dir).expect("create job summaries dir");
    let command_hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&json!(["/bin/true"])).expect("command json"))
    );
    let project_str = project.display().to_string();
    for i in 0..FINISHED_JOBS {
        let job_id = format!("job-{i:032x}");
        let started_at_ms = old_base_ms + (i as u64) * 500;
        let record_bytes = serde_json::to_vec(&json!({
            "job_id": job_id,
            "wake_id": format!("wake-job-{i:06}"),
            "registration_id": format!("reg-job-{i:06}"),
            "room_id": room_id,
            "agent_id": agent_id,
            "request": {
                "command": ["/bin/true"],
                "cwd": null,
                "env": [],
                "needs": {},
                "timeout_s": 3600,
                "wait_s": 0,
                "outputs": []
            },
            "workspace": project_str,
            "cwd": project_str,
            "placement": "local",
            "started_at_ms": started_at_ms,
            "running_at_ms": started_at_ms + 5,
            "state": "finished",
            "allocation_ref": null,
            "capability_revision": null,
            "machine_label": null,
            "address": null,
            "result": {
                "exit_code": 0,
                "output_tail": "ok",
                "log": "",
                "files_back": [],
                "conflicts": [],
                "ran_on": { "machine": "this machine", "ip": null },
                "duration_ms": 25,
                "outcome": "completed"
            },
            "exec_id": null,
            "class_id": null,
            "rate_per_minute": null,
            "estimate_micros": null,
            "deleted": false,
            "remote_available": false,
            "remote_refusal": null,
            "estimated_minutes": null,
            "memory_mib": null
        }))
        .expect("serialize job record");
        let body_path = jobs_dir.join(format!("{job_id}.json"));
        std::fs::write(&body_path, &record_bytes).expect("write job body");
        let mtime = modified_ns(&body_path);
        let summary_bytes = serde_json::to_vec(&json!({
            "view": {
                "job_id": job_id,
                "agent_id": agent_id,
                "command": "/bin/true",
                "state": "finished",
                "placement": "local",
                "started_at_ms": started_at_ms,
                "machine_label": null,
                "address": null,
                "class_id": null,
                "rate_per_minute": null,
                "estimate_micros": null,
                "deleted": false,
                "result": {
                    "exit_code": 0,
                    "reason": null,
                    "files_back_count": 0,
                    "conflicts_count": 0,
                    "ran_on": { "machine": "this machine", "ip": null },
                    "duration_ms": 25,
                    "outcome": "completed"
                },
                "read_error": null
            },
            "workspace": project_str,
            "cwd": project_str,
            "command_hash": command_hash,
            "exec_id": null,
            "remote_available": false,
            "remote_refusal": null,
            "estimated_minutes": null,
            "memory_mib": 0,
            "record_bytes": record_bytes.len() as u64,
            "record_modified_ns": mtime
        }))
        .expect("serialize job summary");
        std::fs::write(summary_dir.join(format!("{job_id}.json")), &summary_bytes)
            .expect("write job summary");
    }

    (db_path, jobs_dir, summary_dir)
}

#[derive(Debug)]
struct CaseMeasurement {
    rest_cpu_s_per_min: f64,
    work_cpu_s_per_min: f64,
    prompts_submitted: usize,
    state_reads: usize,
}

async fn run_case(label: &str, seed: bool, phase: Duration) -> CaseMeasurement {
    let scratch = std::env::temp_dir().join(format!(
        "row2616-{label}-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));
    let env: Vec<(&str, OsString)> = vec![("CHARIOX_PROVIDER_DEV_STUB", "1".into())];

    // Phase 0: bootstrap the kernel once to create Room + Agent, then stop cleanly.
    let (session_id, agent_id) = {
        let mut kernel = real_kernel::start(&scratch, &env, None);
        let mut socket = connect(&kernel).await;
        let session_id = create_session(&mut socket, &scratch).await;
        let state = request(
            &mut socket,
            json!({"GetSessionState": {"session_id": session_id}}),
        )
        .await
        .expect("get initial session state");
        let agent_id = state["SessionState"]["session"]["agents"][0]["id"]
            .as_str()
            .expect("default agent id")
            .to_string();
        drop(socket);
        let status = kernel.terminate_within(Duration::from_secs(15)).await;
        assert!(
            status.success(),
            "{label}: bootstrap shutdown failed: {status}"
        );
        // Keep scratch across restart by forgetting drop's cleanup via re-creation?
        // real_kernel::Kernel::drop removes scratch, so move home/.chariox & project out first.
        let preserved = std::env::temp_dir().join(format!(
            "row2616-keep-{label}-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::rename(&scratch, &preserved).expect("preserve bootstrapped scratch");
        drop(kernel);
        std::fs::rename(&preserved, &scratch).expect("restore bootstrapped scratch");
        (session_id, agent_id)
    };

    let home_chariox = scratch.join("home/.chariox");
    let seeded_paths = if seed {
        Some(seed_finished_history(
            &home_chariox,
            &scratch.join("project"),
            &session_id,
            &agent_id,
        ))
    } else {
        None
    };

    // Start the real kernel under measurement.
    let _ = std::fs::remove_file(scratch.join("kernel.token"));
    let mut kernel = real_kernel::start(&scratch, &env, None);
    let mut socket = connect(&kernel).await;
    let pid = kernel.pid();

    // Warmup so startup recovery settles before timing starts.
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Phase 1: AT REST (includes periodic lifecycle sweeps and idle wake ticks).
    let rest_t0 = Instant::now();
    let rest_cpu0 = proc_cpu_seconds(pid);
    tokio::time::sleep(phase).await;
    let rest_cpu1 = proc_cpu_seconds(pid);
    let rest_elapsed = rest_t0.elapsed().as_secs_f64();
    let rest_cpu_s_per_min = (rest_cpu1 - rest_cpu0).max(0.0) * 60.0 / rest_elapsed;

    // Phase 2: ONE WORKING AGENT (slow-structured delay-3000ms keeps active turns running so
    // the 1 s wake scheduler beat runs, plus a live subscriber and periodic Room state reads).
    let attached = request(
        &mut socket,
        json!({"AttachToSession": {
            "session_id": session_id,
            "client_id": format!("row2616-{label}"),
            "capability_level": "FullTerminal"
        }}),
    )
    .await
    .expect("attach to session");
    let attachment_id = attached["SessionAttached"]["attachment"]["id"]
        .as_str()
        .expect("attachment id")
        .to_string();
    let launched = request(
        &mut socket,
        json!({"LaunchProviderRun": {
            "session_id": session_id,
            "agent_id": agent_id,
            "adapter_key": "dev-stub",
            "provider": "slow-structured",
            "account_profile": "default",
            "model": "sonnet",
            "variant": "delay-3000ms"
        }}),
    )
    .await
    .expect("launch dev-stub slow-structured provider");
    let run_id = launched["ProviderRunLaunchAccepted"]["provider_run"]["id"]
        .as_str()
        .expect("provider run id")
        .to_string();
    let ready_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let info = request(
            &mut socket,
            json!({"GetProviderRun": {"provider_run_id": run_id}}),
        )
        .await
        .expect("get provider run");
        if info["ProviderRun"]["provider_run"]["state"] == "Running" {
            break;
        }
        assert!(
            Instant::now() < ready_deadline,
            "provider run did not start"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Open a live subscriber socket that receives Room snapshots and delta events.
    let mut sub_socket = connect(&kernel).await;
    sub_socket
        .send(Message::Text(
            json!({
                "type": "subscribe",
                "request_id": "sub-row2616",
                "session_id": session_id,
                "attachment_id": attachment_id,
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send subscribe");
    let drain_handle = tokio::spawn(async move {
        while let Some(Ok(msg)) = sub_socket.next().await {
            if let Message::Ping(data) = msg {
                let _ = sub_socket.send(Message::Pong(data)).await;
            }
        }
    });

    // Brief settle after initial subscribe snapshot.
    tokio::time::sleep(Duration::from_secs(1)).await;

    let work_t0 = Instant::now();
    let work_cpu0 = proc_cpu_seconds(pid);
    let mut prompts_submitted = 0usize;
    let mut state_reads = 0usize;
    let mut next_prompt_at = Instant::now();
    let mut next_state_at = Instant::now() + Duration::from_secs(2);
    while work_t0.elapsed() < phase {
        let now = Instant::now();
        if now >= next_prompt_at {
            let prompt_res = request(
                &mut socket,
                json!({"SubmitPrompt": {
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "target_agent_id": agent_id,
                    "prompt": format!("row2616 turn {prompts_submitted}"),
                    "attachments": []
                }}),
            )
            .await;
            assert!(
                prompt_res.is_ok(),
                "{label}: SubmitPrompt failed: {prompt_res:?}"
            );
            prompts_submitted += 1;
            next_prompt_at = now + Duration::from_millis(3_500);
        }
        if now >= next_state_at {
            let state_res = request(
                &mut socket,
                json!({"GetSessionState": {"session_id": session_id}}),
            )
            .await;
            assert!(
                state_res.is_ok(),
                "{label}: GetSessionState failed: {state_res:?}"
            );
            state_reads += 1;
            next_state_at = now + Duration::from_secs(5);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let work_cpu1 = proc_cpu_seconds(pid);
    let work_elapsed = work_t0.elapsed().as_secs_f64();
    let work_cpu_s_per_min = (work_cpu1 - work_cpu0).max(0.0) * 60.0 / work_elapsed;

    drain_handle.abort();
    drop(socket);
    let status = kernel.terminate_within(Duration::from_secs(15)).await;
    assert!(status.success(), "{label}: shutdown failed: {status}");

    // Verify NOTHING of the finished wakes, receipts, or jobs was deleted.
    if let Some((db_path, jobs_dir, summary_dir)) = seeded_paths {
        let conn = Connection::open(&db_path).expect("reopen state db after shutdown");
        let wake_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM agent_wakes", [], |r| r.get(0))
            .expect("count agent_wakes");
        let receipt_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM agent_wake_receipts", [], |r| r.get(0))
            .expect("count agent_wake_receipts");
        assert!(
            wake_count >= FINISHED_WAKES as i64,
            "finished wakes were deleted: {wake_count} < {FINISHED_WAKES}"
        );
        assert!(
            receipt_count >= FINISHED_WAKES as i64,
            "finished receipts were deleted: {receipt_count} < {FINISHED_WAKES}"
        );
        let body_count = std::fs::read_dir(&jobs_dir)
            .expect("read jobs dir")
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
            .count();
        let summary_count = std::fs::read_dir(&summary_dir)
            .expect("read job summaries dir")
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
            .count();
        assert!(
            body_count >= FINISHED_JOBS,
            "finished job bodies were deleted: {body_count} < {FINISHED_JOBS}"
        );
        assert!(
            summary_count >= FINISHED_JOBS,
            "finished job summaries were deleted: {summary_count} < {FINISHED_JOBS}"
        );
    }

    drop(kernel);

    CaseMeasurement {
        rest_cpu_s_per_min,
        work_cpu_s_per_min,
        prompts_submitted,
        state_reads,
    }
}

#[tokio::test]
#[ignore = "row 2616 real-kernel 20k-wake/14k-job CPU benchmark (~4.5 min); run with --ignored --nocapture"]
async fn finished_wakes_and_jobs_do_not_raise_kernel_cpu_over_empty_store() {
    let phase = phase_duration();
    let empty = run_case("empty", false, phase).await;
    let seeded = run_case("seeded", true, phase).await;

    let rest_ratio = if empty.rest_cpu_s_per_min > 0.0 {
        seeded.rest_cpu_s_per_min / empty.rest_cpu_s_per_min
    } else {
        f64::INFINITY
    };
    let work_ratio = if empty.work_cpu_s_per_min > 0.0 {
        seeded.work_cpu_s_per_min / empty.work_cpu_s_per_min
    } else {
        f64::INFINITY
    };
    eprintln!(
        "ROW2616_BENCH phase_s={} empty_rest_cpu_s_min={:.3} seeded_rest_cpu_s_min={:.3} rest_ratio={:.3} empty_work_cpu_s_min={:.3} seeded_work_cpu_s_min={:.3} work_ratio={:.3} prompts={}/{} state_reads={}/{}",
        phase.as_secs(),
        empty.rest_cpu_s_per_min,
        seeded.rest_cpu_s_per_min,
        rest_ratio,
        empty.work_cpu_s_per_min,
        seeded.work_cpu_s_per_min,
        work_ratio,
        empty.prompts_submitted,
        seeded.prompts_submitted,
        empty.state_reads,
        seeded.state_reads,
    );

    let rest_limit = empty.rest_cpu_s_per_min * MAX_CPU_RATIO;
    assert!(
        seeded.rest_cpu_s_per_min <= rest_limit,
        "at rest with {FINISHED_WAKES} finished wakes and {FINISHED_JOBS} finished jobs, kernel used {:.3} CPU s/min vs {:.3} empty (limit {:.3}, +10% max)",
        seeded.rest_cpu_s_per_min,
        empty.rest_cpu_s_per_min,
        rest_limit
    );
    let work_limit = empty.work_cpu_s_per_min * MAX_CPU_RATIO;
    assert!(
        seeded.work_cpu_s_per_min <= work_limit,
        "with one working agent and {FINISHED_WAKES} finished wakes + {FINISHED_JOBS} finished jobs, kernel used {:.3} CPU s/min vs {:.3} empty (limit {:.3}, +10% max)",
        seeded.work_cpu_s_per_min,
        empty.work_cpu_s_per_min,
        work_limit
    );
}
