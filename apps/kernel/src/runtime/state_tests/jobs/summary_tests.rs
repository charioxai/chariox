use super::*;

async fn completed() -> (tests::Fixture, Record) {
    let fixture = tests::fixture().await;
    let (state, run, task, _) = &fixture;
    let value = state
        .dispatch_job_tool(
            Some(run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/true"],"wait_s":5}),
            task,
        )
        .await
        .unwrap();
    let record = state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .read(value["job_id"].as_str().unwrap())
        .unwrap();
    (fixture, record)
}

#[tokio::test]
async fn job_summary_lists_counts_without_returning_retained_output_or_paths() {
    let ((state, run, task, _workspace), mut record) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let result = record.result.as_mut().unwrap();
    result.output_tail = "large retained output".repeat(4000);
    result.files_back = vec!["some/private/artifact".into(); 2000];
    result.conflicts = vec!["some/private/conflict".into(); 1000];
    driver.save(&record).unwrap();
    let rows = serde_json::to_value(state.session_jobs(&task.room_id)).unwrap();
    assert_eq!(rows[0]["result"]["files_back_count"], 2000);
    assert_eq!(rows[0]["result"]["conflicts_count"], 1000);
    assert!(rows[0]["result"].get("output_tail").is_none());
    assert!(serde_json::to_vec(&rows).unwrap().len() < 4096);
    let opened = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.status",
            &serde_json::json!({"job_id":record.job_id}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(
        opened["result"]["output_tail"],
        record.result.as_ref().unwrap().output_tail
    );
    assert_eq!(
        opened["result"]["files_back"].as_array().unwrap().len(),
        2000
    );
}

#[tokio::test]
async fn job_summary_keeps_the_reason_when_a_named_execution_machine_is_lost() {
    let ((state, _run, task, _workspace), mut record) = completed().await;
    record.placement = JobPlacement::Remote;
    record.machine_label = Some("worker".into());
    let result = record.result.as_mut().unwrap();
    result.exit_code = None;
    result.outcome = JobOutcome::MachineLost;
    let reason = "The Room lost contact with this job on its execution kernel.";
    result.output_tail = reason.into();
    state.job_driver().unwrap().save(&record).unwrap();

    let rows = state.session_jobs(&task.room_id);
    let summary = rows[0].result.as_ref().unwrap();
    assert_eq!(summary.outcome, JobOutcome::MachineLost);
    assert_eq!(summary.reason.as_deref(), Some(reason));
}

#[tokio::test]
async fn job_summary_estimates_are_room_scoped_and_do_not_open_full_results() {
    let ((state, _run, task, _workspace), mut record) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    record.result.as_mut().unwrap().duration_ms = 1000;
    driver.save(&record).unwrap();
    let mut second = record.clone();
    second.job_id = "job-summary-second".into();
    second.started_at_ms += 1;
    second.result.as_mut().unwrap().duration_ms = 1200;
    driver.save(&second).unwrap();
    let mut other = second.clone();
    other.job_id = "job-summary-other-room".into();
    other.room_id = "another-room".into();
    other.started_at_ms += 1;
    other.result.as_mut().unwrap().duration_ms = 80000;
    driver.save(&other).unwrap();
    let mut next = record.clone();
    next.result = None;
    assert_eq!(state.job_duration_estimate(&next), Some(1100));
    // A result is deliberately unavailable: listing and admission use only its header.
    std::fs::remove_file(driver.path(&record.job_id).unwrap()).unwrap();
    assert_eq!(state.job_duration_estimate(&next), Some(1100));
    assert_eq!(state.session_jobs(&task.room_id).len(), 2);
}

#[tokio::test]
async fn job_summary_reports_unreadable_and_missing_results_without_losing_the_row() {
    let ((state, run, task, _workspace), record) = completed().await;
    let path = state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .path(&record.job_id)
        .unwrap();
    assert_eq!(state.session_jobs(&task.room_id).len(), 1);
    std::fs::write(&path, b"corrupt result").unwrap();
    assert!(state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.status",
            &serde_json::json!({"job_id":record.job_id}),
            &task
        )
        .await
        .is_err());
    let rows = serde_json::to_value(state.session_jobs(&task.room_id)).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert!(rows[0]["read_error"]
        .as_str()
        .unwrap()
        .contains("unreadable"));
    std::fs::remove_file(&path).unwrap();
    assert!(state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.status",
            &serde_json::json!({"job_id":record.job_id}),
            &task
        )
        .await
        .is_err());
    let rows = serde_json::to_value(state.session_jobs(&task.room_id)).unwrap();
    assert!(rows[0]["read_error"].as_str().unwrap().contains("missing"));
}

#[tokio::test]
async fn job_summary_same_size_corruption_and_damaged_header_keep_the_owned_row() {
    let ((state, _run, task, _workspace), record) = completed().await;
    let path = state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .path(&record.job_id)
        .unwrap();
    let size = std::fs::metadata(&path).unwrap().len() as usize;
    std::fs::write(&path, vec![b'x'; size]).unwrap();
    let rows = serde_json::to_value(state.session_jobs(&task.room_id)).unwrap();
    assert_eq!(rows[0]["job_id"], record.job_id);
    assert!(rows[0]["read_error"]
        .as_str()
        .unwrap()
        .contains("unreadable"));
    use sha2::{Digest, Sha256};
    let header = path
        .parent()
        .unwrap()
        .join("summaries")
        .join(format!("{:x}", Sha256::digest(task.room_id.as_bytes())))
        .join(&task.agent_id)
        .join(format!("{}.json", record.job_id));
    std::fs::write(header, b"broken header").unwrap();
    let rows = serde_json::to_value(state.session_jobs(&task.room_id)).unwrap();
    assert_eq!(rows[0]["agent_id"], task.agent_id);
    assert!(rows[0]["read_error"]
        .as_str()
        .unwrap()
        .contains("unreadable"));
}

#[tokio::test]
async fn job_summary_own_list_needs_no_run_and_excludes_peer_and_other_room_jobs() {
    let ((state, _run, task, _workspace), record) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut peer = record.clone();
    peer.job_id = "job-peer-list".into();
    peer.agent_id = "peer-agent".into();
    driver.save(&peer).unwrap();
    let mut other = record.clone();
    other.job_id = "job-other-room-list".into();
    other.room_id = "other-room".into();
    driver.save(&other).unwrap();
    std::fs::remove_file(driver.path(&record.job_id).unwrap()).unwrap();
    let result = state
        .dispatch_job_tool(None, "chariox.jobs.list", &serde_json::json!({}), &task)
        .await
        .unwrap();
    let jobs = result["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{result}");
    assert_eq!(jobs[0]["job_id"], record.job_id);
    assert!(jobs[0]["read_error"].as_str().unwrap().contains("missing"));
    assert!(result["next_action"]
        .as_str()
        .unwrap()
        .contains("chariox.jobs.status"));
}

#[tokio::test]
async fn job_summary_own_list_and_status_explain_memory_pressure_and_next_step() {
    let (state, run, task, workspace) = tests::fixture().await;
    let admission = crate::runtime::process_resources::LaunchAdmission::default();
    let busy = admission
        .reserve_with_memory(
            "other-job",
            &["cat".into()],
            workspace.path(),
            true,
            // The host's live headroom can exceed the configured command pool.
            u64::MAX,
        )
        .unwrap();
    let job = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/true"],"needs":{"memory_gib":1}}),
            &task,
        )
        .await
        .unwrap();
    let id = job["job_id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while state
            .job_wake_driver
            .as_ref()
            .unwrap()
            .read(id)
            .unwrap()
            .state
            != "queued"
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let status = state
        .dispatch_job_tool(
            None,
            "chariox.jobs.status",
            &serde_json::json!({"job_id":id}),
            &task,
        )
        .await
        .unwrap();
    let list = state
        .dispatch_job_tool(None, "chariox.jobs.list", &serde_json::json!({}), &task)
        .await;
    drop(busy);
    state
        .dispatch_job_tool(
            None,
            "chariox.jobs.cancel",
            &serde_json::json!({"job_id":id}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(status["waiting"]["reason"], "memory", "{status}");
    assert!(
        status["waiting"]["need_bytes"].as_u64().unwrap()
            > status["waiting"]["free_bytes"].as_u64().unwrap()
    );
    assert!(status["next_action"].as_str().unwrap().contains("Wait"));
    let list = list.unwrap();
    assert_eq!(list["waiting"][0]["job_id"], id, "{list}");
    assert_eq!(list["waiting"][0]["pressure"]["reason"], "memory");
}

/// Row 779: a job held for memory is told the room it was held from and what
/// reserves it, with its own agent's jobs by id, in the sample that held it.
#[tokio::test]
async fn a_job_held_for_memory_names_the_room_and_each_reservation_that_took_it() {
    use crate::runtime::process_resources::size;
    let (state, run, task, workspace) = tests::fixture().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let (caller, turn) = (&state, (&run, &task));
    let job = move |command: serde_json::Value| async move {
        caller
            .dispatch_job_tool(Some(turn.0), "chariox.jobs.run", &command, turn.1)
            .await
    };
    let own = job(serde_json::json!({"command":["/bin/sleep","30"],"needs":{"memory_gib":2}}))
        .await
        .unwrap();
    let own = own["job_id"].as_str().unwrap().to_string();
    let until = move |id: String, wanted: &'static str| async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            while driver.read(&id).unwrap().state != wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("job {id} never became {wanted}"));
    };
    until(own.clone(), "running").await;
    // A finished job of the same agent whose saved body claims the running job's
    // exec: naming reservations reads only live jobs, never a finished result body.
    let done = job(serde_json::json!({"command":["/bin/true"]}))
        .await
        .unwrap();
    let done = done["job_id"].as_str().unwrap().to_string();
    until(done.clone(), "finished").await;
    let mut stale = driver.read(&done).unwrap();
    assert!(stale.result.is_some());
    stale.exec_id = driver.read(&own).unwrap().exec_id;
    driver.save(&stale).unwrap();
    // The running job finishes while a lookup runs: its body is rewritten after
    // its header was read, so the body no longer says what the header did. Naming
    // reservations reads only the header and never opens that body.
    let body = driver.path(&own).unwrap();
    let saved = std::fs::read(&body).unwrap();
    let stamp = std::fs::metadata(&body).unwrap().modified().unwrap();
    let rewrite = |bytes: &[u8]| {
        std::fs::write(&body, bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&body)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    };
    rewrite(&vec![b'x'; saved.len()]);
    // Another agent's started command reserving more than any host has.
    let other = 1u64 << 50;
    let busy = crate::runtime::process_resources::LaunchAdmission::default()
        .reserve_with_memory(
            "row779-other",
            &["cat".into()],
            workspace.path(),
            true,
            other,
        )
        .unwrap();
    let held = job(serde_json::json!({"command":["/bin/true"],"needs":{"memory_gib":1}}))
        .await
        .unwrap();
    let held = held["job_id"].as_str().unwrap().to_string();
    until(held.clone(), "queued").await;
    let status = state
        .dispatch_job_tool(
            None,
            "chariox.jobs.status",
            &serde_json::json!({"job_id":held}),
            &task,
        )
        .await
        .unwrap();
    // Listing the agent's jobs, held rows included, opens no job body: a job that finishes during
    // the list is never read whole (reviewer P2).
    driver.body_reads.lock().unwrap().clear();
    let list = state
        .dispatch_job_tool(None, "chariox.jobs.list", &serde_json::json!({}), &task)
        .await
        .unwrap();
    let opened = std::mem::take(&mut *driver.body_reads.lock().unwrap());
    drop(busy);
    rewrite(&saved);
    for id in [&held, &own] {
        state
            .dispatch_job_tool(
                None,
                "chariox.jobs.cancel",
                &serde_json::json!({"job_id":id}),
                &task,
            )
            .await
            .unwrap();
    }
    assert!(opened.is_empty(), "jobs.list opened job bodies: {opened:?}");
    let action = status["next_action"].as_str().unwrap();
    assert!(
        action.starts_with("Held for memory: it needs 1 GB (its declared need) and 0 GB is free."),
        "{action}"
    );
    assert!(action.contains("available above a"), "{action}");
    assert!(action.contains("margin"), "{action}");
    // The own job's reservation is its declared 2 GB less the little it uses.
    assert!(
        action.contains(&format!("by this agent's job {own}")),
        "{action}"
    );
    assert!(
        action.contains(&format!("{} by 1 other started command", size(other))),
        "{action}"
    );
    assert!(action.ends_with(super::query::WAIT_ACTION), "{action}");
    let waiting = list["waiting"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["job_id"] == held.as_str())
        .unwrap_or_else(|| panic!("{list}"));
    assert!(
        waiting["next_action"]
            .as_str()
            .unwrap()
            .contains(&format!("by this agent's job {own}")),
        "{list}"
    );
}

// Row 684: a child whose job history passes the 64 KiB result shows its current job first,
// says how many older jobs were left out, and an agent pages back to the first job with the
// same status request.
#[tokio::test]
async fn an_agent_status_lists_jobs_newest_first_and_pages_back_to_the_first() {
    let ((state, _run, task, _workspace), record) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    for n in 0..300u64 {
        let mut older = record.clone();
        older.job_id = format!("job-{n:032x}");
        older.started_at_ms = 1_000 + n;
        driver.save(&older).unwrap();
    }
    let session = state
        .owned
        .session_store
        .get_session(&task.room_id)
        .unwrap();
    let agent = state.owned.agent_store.get_agent(&task.agent_id).unwrap();
    let status = |before: Option<String>| {
        let mut arguments = serde_json::json!({"agent": agent.id()});
        if let Some(before) = before {
            arguments["before"] = before.into();
        }
        let result = state.handle_get_session_agent_runtime_tool(&session, &agent, arguments);
        assert!(result.ok, "{:?}", result.payload);
        assert!(serde_json::to_vec(&result.payload).unwrap().len() <= 64 * 1024);
        result.payload["agent"].clone()
    };
    let first = status(None);
    assert_eq!(
        first["jobs"][0]["job_id"], record.job_id,
        "the current job comes first"
    );
    assert!(
        first["older_jobs"].is_string(),
        "the history passes the 64 KiB result"
    );
    let mut listed = first["jobs"].as_array().unwrap().len();
    let mut page = first;
    while let Some(line) = page["older_jobs"].as_str() {
        let before = line.split('"').nth(1).unwrap().to_owned();
        assert!(
            line.starts_with(&format!("{} older jobs not shown", 301 - listed)),
            "{line}"
        );
        page = status(Some(before));
        listed += page["jobs"].as_array().unwrap().len();
    }
    assert_eq!(listed, 301, "every job is listed once");
    let jobs = page["jobs"].as_array().unwrap();
    assert_eq!(jobs.last().unwrap()["job_id"], format!("job-{:032x}", 0));
}

#[tokio::test]
async fn row2616_live_jobs_stay_apart_from_finished_jobs_while_history_remains_readable() {
    let ((state, run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let state_root = state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root();
    let jobs_dir = state_root.join("jobs");
    use sha2::{Digest, Sha256};
    let room_hash = format!("{:x}", Sha256::digest(task.room_id.as_bytes()));
    let summary_dir = jobs_dir
        .join("summaries")
        .join(&room_hash)
        .join(&task.agent_id);

    // Seed 200 historical finished job records + summaries directly on disk without touching recent.
    let mut historical_id = String::new();
    for i in 0..200usize {
        let mut hist = finished_template.clone();
        hist.job_id = format!("job-a0{:030x}", i);
        hist.started_at_ms = 1_000 + i as u64;
        if i == 0 {
            historical_id = hist.job_id.clone();
        }
        let body_bytes = serde_json::to_vec(&hist).unwrap();
        let body_path = jobs_dir.join(format!("{}.json", hist.job_id));
        std::fs::write(&body_path, &body_bytes).unwrap();
        let mtime = std::fs::metadata(&body_path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            .to_string();
        let header = super::summary::Summary::new(&hist, body_bytes.len() as u64, mtime);
        std::fs::write(
            summary_dir.join(format!("{}.json", hist.job_id)),
            serde_json::to_vec(&header).unwrap(),
        )
        .unwrap();
    }

    // Save one live job and verify it lives in jobs/live/ while finished jobs do not.
    let mut live_job = finished_template.clone();
    live_job.job_id = format!("job-b0{:030x}", 1);
    live_job.state = "running".into();
    live_job.result = None;
    live_job.started_at_ms = finished_template.started_at_ms + 100;
    driver.save(&live_job).unwrap();

    let live_ids: Vec<String> = state
        .live_session_jobs(&task.room_id)
        .into_iter()
        .map(|j| j.job_id)
        .collect();
    assert_eq!(live_ids, vec![live_job.job_id.clone()]);

    // Session view returns live + recent finished (2 jobs), never scanning the 200 historical ones.
    let session_view_ids: Vec<String> = state
        .session_jobs(&task.room_id)
        .into_iter()
        .map(|j| j.job_id)
        .collect();
    assert_eq!(
        session_view_ids,
        vec![finished_template.job_id.clone(), live_job.job_id.clone()]
    );

    // Finishing the live job removes it from jobs/live/ while keeping it in session_jobs & summaries.
    live_job.state = "finished".into();
    live_job.result = finished_template.result.clone();
    driver.save(&live_job).unwrap();
    assert!(state.live_session_jobs(&task.room_id).is_empty());
    assert!(state.queued_job_processes(&task.room_id).is_empty());

    // Historical finished jobs are NOT deleted and remain readable by status and list.
    let opened = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.status",
            &serde_json::json!({"job_id": historical_id}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(opened["job_id"], historical_id);
    assert_eq!(state.own_headers(&task.room_id, &task.agent_id).len(), 202);
}

fn job_index_paths(
    state: &KernelRuntimeState,
    room_id: &str,
    agent_id: &str,
    job_id: &str,
) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    use sha2::{Digest, Sha256};
    let root = state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs");
    let room_hash = format!("{:x}", Sha256::digest(room_id.as_bytes()));
    let body = root.join(format!("{job_id}.json"));
    let summary = root
        .join("summaries")
        .join(&room_hash)
        .join(agent_id)
        .join(format!("{job_id}.json"));
    let live = root
        .join("live")
        .join(&room_hash)
        .join(agent_id)
        .join(format!("{job_id}.json"));
    let recent = root.join("recent").join(format!("{room_hash}.json"));
    (body, summary, live, recent)
}

#[tokio::test]
async fn row2616_crash_between_finished_summary_and_live_remove_reconciles_to_finished() {
    let ((state, _run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut job = finished_template.clone();
    job.job_id = format!("job-c0{:030x}", 1);
    job.state = "running".into();
    job.result = None;
    job.exec_id = Some("exec-crash-1".into());
    job.started_at_ms = finished_template.started_at_ms + 10;
    driver.save(&job).unwrap();

    let (body_path, summary_path, live_path, recent_path) =
        job_index_paths(&state, &task.room_id, &task.agent_id, &job.job_id);
    let stale_live_bytes = std::fs::read(&live_path).unwrap();

    // Transition running -> finished, then simulate crash after writing body + summary
    // and before removing jobs/live/ (and before updating jobs/recent/).
    job.state = "finished".into();
    job.result = finished_template.result.clone();
    driver.save(&job).unwrap();
    std::fs::write(&live_path, &stale_live_bytes).unwrap();
    let _ = std::fs::remove_file(&recent_path);

    // 1) Restart recovery (ensure_live) removes stale live index entry for a finished job.
    super::summary::ensure_live(&state, &job);
    assert!(
        !live_path.exists(),
        "ensure_live must remove stale jobs/live entry for finished record"
    );

    // 2) Direct read without ensure_live reconciles stale jobs/live against canonical summary.
    std::fs::write(&live_path, &stale_live_bytes).unwrap();
    let _ = std::fs::remove_file(&recent_path);
    assert!(
        state
            .live_session_jobs(&task.room_id)
            .iter()
            .all(|j| j.job_id != job.job_id),
        "finished job with stale jobs/live entry must not appear live"
    );

    // Re-seed stale live entry to verify read_session_view directly too.
    std::fs::write(&live_path, &stale_live_bytes).unwrap();
    let _ = std::fs::remove_file(&recent_path);
    let view = state
        .session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == job.job_id)
        .expect("finished job must remain visible in session_jobs");
    assert_eq!(view.state, "finished");
    assert!(
        view.result.is_some(),
        "finished result summary must be kept"
    );
    assert_eq!(
        view.read_error, None,
        "valid finished job must not show read_error"
    );
    assert!(
        !live_path.exists(),
        "stale live index entry must be cleaned"
    );
    assert!(
        body_path.is_file() && summary_path.is_file(),
        "truth record and summary must stay"
    );
}

#[tokio::test]
async fn row2616_crash_between_finished_body_and_summary_reconciles_from_truth_record() {
    let ((state, _run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut job = finished_template.clone();
    job.job_id = format!("job-c0{:030x}", 2);
    job.state = "running".into();
    job.result = None;
    job.exec_id = Some("exec-crash-2".into());
    job.started_at_ms = finished_template.started_at_ms + 20;
    driver.save(&job).unwrap();

    let (body_path, summary_path, live_path, recent_path) =
        job_index_paths(&state, &task.room_id, &task.agent_id, &job.job_id);
    let _ = std::fs::remove_file(&recent_path);

    // Simulate crash right after writing the finished body record, before writing summary or removing live.
    job.state = "finished".into();
    job.result = finished_template.result.clone();
    let finished_bytes = serde_json::to_vec(&job).unwrap();
    super::record::atomic_write(&body_path, &finished_bytes).unwrap();

    let view = state
        .session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == job.job_id)
        .expect("finished job must remain visible in session_jobs after body-only crash");
    assert_eq!(view.state, "finished");
    assert!(view.result.is_some());
    assert_eq!(view.read_error, None);
    assert!(!live_path.exists(), "stale live index must be removed");
    assert!(summary_path.is_file() && body_path.is_file());
    assert!(state
        .live_session_jobs(&task.room_id)
        .iter()
        .all(|j| j.job_id != job.job_id));
}

#[tokio::test]
async fn row2616_crash_between_live_update_summary_and_live_index_keeps_job_live() {
    let ((state, _run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut job = finished_template.clone();
    job.job_id = format!("job-c0{:030x}", 3);
    job.state = "queued".into();
    job.result = None;
    job.exec_id = None;
    job.started_at_ms = finished_template.started_at_ms + 30;
    driver.save(&job).unwrap();

    let (_body_path, _summary_path, live_path, _recent_path) =
        job_index_paths(&state, &task.room_id, &task.agent_id, &job.job_id);
    let stale_live_bytes = std::fs::read(&live_path).unwrap();

    // Transition queued -> running (live -> live), then simulate crash before updating jobs/live/.
    job.state = "running".into();
    job.exec_id = Some("exec-crash-3".into());
    driver.save(&job).unwrap();
    std::fs::write(&live_path, &stale_live_bytes).unwrap();

    // 1) Restart recovery (ensure_live) refreshes stale live_path.
    super::summary::ensure_live(&state, &job);
    let live_after_ensure = state
        .live_session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == job.job_id)
        .expect("ensure_live must refresh stale live_path so running job stays listed");
    assert_eq!(live_after_ensure.state, "running");
    assert_eq!(live_after_ensure.read_error, None);

    // 2) Direct read_live / live_agent_jobs without ensure_live also refreshes stale live_path.
    std::fs::write(&live_path, &stale_live_bytes).unwrap();
    let live_direct = state
        .live_session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == job.job_id)
        .expect("read_live must reconcile stale live_path so running job never drops out");
    assert_eq!(live_direct.state, "running");
    assert_eq!(live_direct.read_error, None);

    std::fs::write(&live_path, &stale_live_bytes).unwrap();
    let live_agent = super::summary::read_live_for_agent(&state, &task.room_id, &task.agent_id)
        .into_iter()
        .find(|s| s.view.job_id == job.job_id)
        .expect("read_live_for_agent must reconcile stale live_path");
    assert_eq!(live_agent.view.state, "running");
    assert_eq!(live_agent.view.read_error, None);
}

#[tokio::test]
async fn row2616_crash_between_live_body_and_summary_reconciles_from_truth_record() {
    let ((state, _run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut job = finished_template.clone();
    job.job_id = format!("job-c0{:030x}", 4);
    job.state = "queued".into();
    job.result = None;
    job.exec_id = None;
    job.started_at_ms = finished_template.started_at_ms + 40;
    driver.save(&job).unwrap();

    let (body_path, _summary_path, _live_path, _recent_path) =
        job_index_paths(&state, &task.room_id, &task.agent_id, &job.job_id);

    // Simulate crash right after writing updated running body, before writing summary or live index.
    job.state = "running".into();
    job.exec_id = Some("exec-crash-4".into());
    let updated_bytes = serde_json::to_vec(&job).unwrap();
    super::record::atomic_write(&body_path, &updated_bytes).unwrap();

    let live = state
        .live_session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == job.job_id)
        .expect("running job must stay live after crash between body and summary write");
    assert_eq!(live.state, "running");
    assert_eq!(live.read_error, None);

    let view = state
        .session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == job.job_id)
        .expect("running job must stay visible in session_jobs");
    assert_eq!(view.state, "running");
    assert_eq!(view.read_error, None);
}

#[tokio::test]
async fn row2616_v012_upgrade_store_shows_all_five_jobs_and_allows_stopping_both_running_jobs() {
    let ((state, _run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();
    let store = &state.owned.durable_state_store;

    // 1) Three finished jobs (including the initial completed template + two more).
    let mut finished_ids = vec![finished_template.job_id.clone()];
    for idx in 1..=2u64 {
        let mut fin = finished_template.clone();
        fin.job_id = format!("job-v012-fin-{idx:020x}");
        fin.wake_id = format!("wake-v012-fin-{idx}");
        fin.registration_id = format!("reg-v012-fin-{idx}");
        fin.started_at_ms = finished_template.started_at_ms + idx * 10;
        driver.save(&fin).unwrap();
        finished_ids.push(fin.job_id);
    }

    // 2) One running local job with an armed pre-boot wake.
    let mut local_job = finished_template.clone();
    local_job.job_id = format!("job-v012-local-{:018x}", 1);
    local_job.wake_id = "wake-v012-local-1".into();
    local_job.registration_id = "completion-wake-v012-local-1".into();
    local_job.state = "running".into();
    local_job.result = None;
    local_job.exec_id = Some("exec-v012-local-1".into());
    local_job.started_at_ms = finished_template.started_at_ms + 100;
    driver.save(&local_job).unwrap();

    let local_wake = crate::durable_state::agent_lifecycle::AgentWake {
        id: local_job.wake_id.clone(),
        task_id: task.task_id.clone(),
        room_id: task.room_id.clone(),
        agent_id: task.agent_id.clone(),
        registration_id: local_job.registration_id.clone(),
        kind: "job".into(),
        label: "v012 local job".into(),
        state: "starting".into(),
        created_at_ms: 1,
        verified_at_ms: Some(1),
        next_due_ms: None,
        interval_ms: None,
        command: vec!["/bin/sleep".into(), "60".into()],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: serde_json::json!({"job_id": local_job.job_id}),
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
    };
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(local_wake),
        })
        .unwrap();

    // 3) One running leased job (running on another machine) with a leased_wake_binding.
    let mut leased_job = finished_template.clone();
    leased_job.job_id = format!("job-v012-leased-{:017x}", 1);
    leased_job.wake_id = "wake-v012-leased-1".into();
    leased_job.registration_id = "completion-wake-v012-leased-1".into();
    leased_job.state = "running".into();
    leased_job.result = None;
    leased_job.exec_id = Some("exec-v012-leased-1".into());
    leased_job.started_at_ms = finished_template.started_at_ms + 200;
    driver.save(&leased_job).unwrap();

    let leased_wake = crate::durable_state::agent_lifecycle::AgentWake {
        id: leased_job.wake_id.clone(),
        task_id: task.task_id.clone(),
        room_id: task.room_id.clone(),
        agent_id: task.agent_id.clone(),
        registration_id: leased_job.registration_id.clone(),
        kind: "job".into(),
        label: "v012 leased job".into(),
        state: "starting".into(),
        created_at_ms: 1,
        verified_at_ms: Some(1),
        next_due_ms: None,
        interval_ms: None,
        command: vec!["/bin/sleep".into(), "60".into()],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: serde_json::json!({"job_id": leased_job.job_id}),
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
    };
    let binding = crate::durable_state::agent_lifecycle::LeasedProcessBinding {
        worker_kernel_id: "worker-kernel-1".into(),
        worker_machine_id: "worker-machine-1".into(),
        execution_lease_id: "lease-v012-1".into(),
        leased_agent_id: "leased-agent-1".into(),
        home_prompt_id: task.prompt_id.clone(),
        worker_provider_run_id: "worker-run-1".into(),
    };
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CreateLeasedWake {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                wake: leased_wake,
                binding,
            },
        )
        .unwrap();

    // Snapshot all five truth record bytes before simulating v0.1.2 store upgrade.
    let all_five = [
        finished_ids[0].as_str(),
        finished_ids[1].as_str(),
        finished_ids[2].as_str(),
        local_job.job_id.as_str(),
        leased_job.job_id.as_str(),
    ];
    let truth_before: Vec<Vec<u8>> = all_five
        .iter()
        .map(|id| std::fs::read(driver.path(id).unwrap()).unwrap())
        .collect();

    // Simulate a v0.1.2 store on disk: remove jobs/live/ and jobs/recent/ completely.
    let state_root = state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root();
    let _ = std::fs::remove_dir_all(state_root.join("jobs/live"));
    let _ = std::fs::remove_dir_all(state_root.join("jobs/recent"));

    // Simulate opening the v0.1.2 store on the new kernel: startup wake recovery runs.
    state
        .recover_driver_wakes(crate::session::unix_epoch_ms())
        .unwrap();

    // All five jobs must be visible in session_jobs with zero read errors.
    let shown = state.session_jobs(&task.room_id);
    for id in all_five {
        let view = shown
            .iter()
            .find(|j| j.job_id == id)
            .unwrap_or_else(|| panic!("v0.1.2 job {id} missing from session_jobs: {shown:?}"));
        assert_eq!(view.read_error, None, "job {id} must have no read_error");
    }

    // Both running jobs (leased AND local) must be visible in live_session_jobs and agent live list.
    let live = state.live_session_jobs(&task.room_id);
    assert!(
        live.iter().any(|j| j.job_id == leased_job.job_id),
        "running leased job must be visible in live_session_jobs after v0.1.2 upgrade: {live:?}"
    );
    assert!(
        live.iter().any(|j| j.job_id == local_job.job_id),
        "running local job must be visible in live_session_jobs after v0.1.2 upgrade: {live:?}"
    );
    let live_agent = state.live_session_jobs_for_agent(&task.room_id, &task.agent_id);
    assert!(
        live_agent.iter().any(|j| j.job_id == leased_job.job_id)
            && live_agent.iter().any(|j| j.job_id == local_job.job_id),
        "both running jobs must be visible in live_session_jobs_for_agent: {live_agent:?}"
    );

    // Both running jobs must be stoppable through the normal Room control path.
    let caller = crate::runtime::command::KernelCaller {
        connection_class: Some(crate::local::KernelConnectionClass::Terminal),
        user_id: Some(task.owner_user_id.clone()),
        ..crate::runtime::command::KernelCaller::default()
    };
    assert!(
        state
            .cancel_session_job(&task.room_id, &caller, &leased_job.job_id)
            .unwrap(),
        "running leased job must be stoppable after v0.1.2 upgrade"
    );
    assert!(
        state
            .cancel_session_job(&task.room_id, &caller, &local_job.job_id)
            .unwrap(),
        "running local job must be stoppable after v0.1.2 upgrade"
    );

    // Truth records of the three finished jobs and the leased job must remain untouched on disk.
    for (idx, id) in all_five.iter().enumerate() {
        if *id != local_job.job_id {
            let after = std::fs::read(driver.path(id).unwrap()).unwrap();
            assert_eq!(
                after, truth_before[idx],
                "truth record for {id} must not be modified during index rebuild"
            );
        }
    }
}

#[tokio::test]
async fn row2616_cut_in_every_write_step_rebuilds_recent_and_stale_finished_summaries_from_truth_record(
) {
    let ((state, _run, task, _workspace), finished_template) = completed().await;
    let driver = state.job_wake_driver.as_ref().unwrap();

    let mut fin2 = finished_template.clone();
    fin2.job_id = format!("job-v012-cut-{:020x}", 2);
    fin2.started_at_ms = finished_template.started_at_ms + 10;
    driver.save(&fin2).unwrap();

    let mut fin3 = finished_template.clone();
    fin3.job_id = format!("job-v012-cut-{:020x}", 3);
    fin3.started_at_ms = finished_template.started_at_ms + 20;
    driver.save(&fin3).unwrap();

    // (a) Half-written / corrupt jobs/recent/<room_hash>.json must be rebuilt from summaries.
    let (_b1, s1, _l1, recent_path) = job_index_paths(
        &state,
        &task.room_id,
        &task.agent_id,
        &finished_template.job_id,
    );
    std::fs::write(&recent_path, b"[{\"truncated\":").unwrap();
    let shown = state.session_jobs(&task.room_id);
    for id in [&finished_template.job_id, &fin2.job_id, &fin3.job_id] {
        assert!(
            shown
                .iter()
                .any(|j| j.job_id == *id && j.read_error.is_none()),
            "finished job {id} missing after half-written jobs/recent/: {shown:?}"
        );
    }

    // (b) 0-byte / half-written finished summary while truth body is valid must rebuild from body.
    std::fs::write(&s1, b"").unwrap();
    let view = state
        .session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == finished_template.job_id)
        .expect("finished job with 0-byte summary must stay visible");
    assert_eq!(
        view.read_error, None,
        "0-byte finished summary with intact truth record must reconcile without read_error"
    );
    assert_eq!(view.state, "finished");

    // (c) Stale finished summary (older than updated truth record, e.g. deleted=true cut mid-write).
    let (b2, s2, _l2, _r2) = job_index_paths(&state, &task.room_id, &task.agent_id, &fin2.job_id);
    let stale_s2 = std::fs::read(&s2).unwrap();
    fin2.deleted = true;
    driver.save(&fin2).unwrap();
    std::fs::write(&s2, &stale_s2).unwrap();
    let truth_b2_before = std::fs::read(&b2).unwrap();

    let view2 = state
        .session_jobs(&task.room_id)
        .into_iter()
        .find(|j| j.job_id == fin2.job_id)
        .expect("finished job with stale summary must stay visible");
    assert_eq!(
        view2.read_error, None,
        "stale finished summary with intact truth record must reconcile without read_error"
    );
    assert!(
        view2.deleted,
        "reconciled finished summary must reflect updated truth record"
    );
    assert_eq!(
        std::fs::read(&b2).unwrap(),
        truth_b2_before,
        "truth record must never be modified during summary rebuild"
    );
}
