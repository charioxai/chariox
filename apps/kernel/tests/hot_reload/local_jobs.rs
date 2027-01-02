// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn a_local_job_completes_once_with_its_output_after_two_hot_reloads() {
    let scratch = TestTempDir::new("hr-job");
    let record = scratch.join("record");
    let mut env = ready_codex(&scratch, &record);
    env.push((
        "CHARIOX_WAKE_SCHEDULER_STALL_FILE",
        scratch.join("wake-stall"),
    ));
    let kernel = start_laptop_kernel(&scratch, &env);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(local_job_drill(&kernel, &record));
}

pub(super) fn ready_codex(scratch: &Path, record: &Path) -> Vec<(&'static str, PathBuf)> {
    let codex = scratch.join("codex");
    std::fs::create_dir_all(record).unwrap();
    std::fs::create_dir_all(scratch.join("codex-home")).unwrap();
    install(
        |file| {
            std::fs::write(
                file,
                format!(
                    "#!/bin/sh\nexec python3 {} \"$@\"\n",
                    scratch.join("fake_codex.py").display()
                ),
            )
            .unwrap();
        },
        &codex,
    );
    std::fs::write(scratch.join("fake_codex.py"), FAKE_CODEX).unwrap();
    vec![
        ("CHARIOX_CODEX_BIN", codex),
        ("CHARIOX_FAKE_CODEX_RECORD", record.to_owned()),
        ("CODEX_HOME", scratch.join("codex-home")),
    ]
}

async fn local_job_drill(kernel: &Kernel, record: &Path) {
    let mut socket = connect(kernel, Duration::from_secs(60)).await;
    let project = kernel.scratch.join("project");
    let (room, task) = open_job_room(&mut socket, &project, record).await;
    let started = job_tool(record, "start", "chariox.jobs.run", json!({
        "work_id": task, "origin_prompt_id": task, "timeout_s": 150, "wait_s": 1,
        "command": ["/bin/sh", "-c", "printf 'before\\npartial-'; printf %s \"$CHARIOX_AGENT_CLI_TOKEN\" > credential; echo $$ > started; while [ ! -f finish ]; do sleep 0.05; done; printf 'line\\nafter\\n'; exit 7"],
    })).await;
    assert_eq!(started["placement"], "local", "{started}");
    let job = started["job_id"].as_str().unwrap();
    wait_for("the local job starts", || project.join("started").exists()).await;
    let runner_pid = std::fs::read_to_string(project.join("started")).unwrap();
    // Row 2775: the job signs in with a credential that names it, before and after a reload.
    let credential = std::fs::read_to_string(project.join("credential")).unwrap();
    std::fs::remove_file(project.join("credential")).unwrap();
    assert_eq!(credential.split('.').count(), 3, "run, job and signature");
    assert!(signs_in(kernel, &credential).await, "before the reload");
    let args = json!({ "work_id": task, "origin_prompt_id": task, "job_id": job });
    let running = job_tool(record, "before", "chariox.jobs.status", args.clone()).await;
    assert_eq!(running["state"], "running", "{running}");
    let armed = request(
        &mut socket,
        json!({"GetSessionState": { "session_id": room }}),
    )
    .await;
    let wake = job_wake(&armed, job);
    let wake_id = wake["id"].as_str().unwrap();
    assert_eq!(wake["fire_count"], 0, "{wake}");

    std::fs::write(record.join("swap"), "").unwrap();
    // A second reload can arrive before the successor's wake scheduler runs.
    let wake_stall = kernel.scratch.join("wake-stall");
    std::fs::write(&wake_stall, "").unwrap();
    for round in 1..=2 {
        let installed = kernel.scratch.join("bin/chariox-kernel");
        install(
            |staged| {
                std::fs::copy(&installed, staged).unwrap();
            },
            &installed,
        );
        let pid = kernel.child.id() as i32;
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        closed_by_the_old_program(socket).await;
        socket = connect(kernel, Duration::from_secs(60)).await;
        assert!(
            signs_in(kernel, &credential).await,
            "after reload {round} the job keeps its own sign-in"
        );
        let after = job_tool(
            record,
            &format!("after-{round}"),
            "chariox.jobs.status",
            args.clone(),
        )
        .await;
        assert_eq!(after["state"], "running", "{after}");
        assert_eq!(
            after["registration_id"], started["registration_id"],
            "{after}"
        );
        assert_eq!(
            std::fs::read_to_string(project.join("started")).unwrap(),
            runner_pid
        );
    }

    std::fs::remove_file(wake_stall).unwrap();
    std::fs::write(project.join("finish"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut poll = 0;
    let finished = loop {
        poll += 1;
        let status = job_tool(
            record,
            &format!("finished-{poll}"),
            "chariox.jobs.status",
            args.clone(),
        )
        .await;
        if status["state"] == "finished" {
            break status;
        }
        assert!(Instant::now() < deadline, "job never finished: {status}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(finished["result"]["outcome"], "completed", "{finished}");
    assert_eq!(finished["result"]["exit_code"], 7, "{finished}");
    assert_eq!(
        finished["result"]["output_tail"], "before\npartial-line\nafter\n",
        "{finished}"
    );
    let log = Path::new(finished["result"]["log"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(log).unwrap(),
        "before\npartial-line\nafter\n"
    );
    let final_state = request(
        &mut socket,
        json!({"GetSessionState": { "session_id": room }}),
    )
    .await;
    let wake = job_wake(&final_state, job);
    assert_eq!(wake["id"], wake_id, "{wake}");
    assert_eq!(wake["fire_count"], 1, "{wake}");
    let tasks = &final_state["SessionState"]["session"]["agent_work"];
    let task = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["work_id"] == task)
        .unwrap();
    let obligations = task["obligations"].as_array().unwrap();
    assert_eq!(obligations.len(), 1, "{task}");
    assert_eq!(obligations[0]["kind"], "job", "{task}");
    assert_eq!(obligations[0]["status"], "failed", "{task}");
    std::fs::write(record.join("go"), "").unwrap();
}

async fn signs_in(kernel: &Kernel, credential: &str) -> bool {
    let mut request = format!("ws://127.0.0.1:{}/kernel", kernel.port)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {credential}").parse().unwrap(),
    );
    connect_async(request).await.is_ok()
}

pub(super) async fn open_job_room(
    socket: &mut Socket,
    project: &Path,
    record: &Path,
) -> (String, String) {
    let created = request(
        socket,
        json!({"CreateSession": {
            "workspace_id": project, "worktree_id": project, "alias": null, "no_subscribe": true,
        }}),
    )
    .await;
    let room = created["SessionCreated"]["session"]["id"].as_str().unwrap();
    let spawned = request(
        socket,
        json!({"SpawnAgent": {
            "session_id": room, "alias": "job-runner", "provider": "codex", "model": "gpt-6-luna",
            "effort": "low", "worktree_id": null, "no_subscribe": true,
        }}),
    )
    .await;
    let agent = spawned["AgentSpawned"]["agent"]["id"].as_str().unwrap();
    let attached = request(
        socket,
        json!({"AttachToSession": {
            "session_id": room, "client_id": "local-job-drill", "capability_level": "FullTerminal",
        }}),
    )
    .await;
    let attachment = attached["SessionAttached"]["attachment"]["id"]
        .as_str()
        .unwrap();
    request(
        socket,
        json!({"SubmitPrompt": {
            "session_id": room, "target_agent_id": agent, "attachment_id": attachment,
            "prompt": "Run the local job drill", "attachments": [],
        }}),
    )
    .await;
    wait_for("the agent opens its turn", || record.join("parts").exists()).await;
    let before = request(socket, json!({"GetSessionState": { "session_id": room }})).await;
    let task = before["SessionState"]["session"]["prompt_states"][agent]["active_prompt"]["id"]
        .as_str()
        .unwrap();
    (room.to_owned(), task.to_owned())
}

pub(super) fn job_wake<'a>(state: &'a Value, job: &str) -> &'a Value {
    let mut wakes = state["SessionState"]["session"]["agent_wakes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|wake| wake["kind"] == "job");
    let wake = wakes.next().unwrap();
    assert_eq!(wake["detail"]["job_id"], job);
    assert!(wakes.next().is_none(), "job opened more than one wake");
    wake
}

pub(super) async fn job_tool(record: &Path, suffix: &str, tool: &str, arguments: Value) -> Value {
    let answer = codex_tools(
        record,
        suffix,
        json!({"jsonrpc": "2.0", "id": 1,
            "method": "tools/call", "params": {"name": tool, "arguments": arguments},
        }),
    )
    .await;
    // The fixture's request directory survives a provider process replacement.
    std::fs::remove_file(record.join(format!("mcp-{suffix}"))).unwrap();
    assert!(answer["error"].is_null(), "{answer}");
    serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap())
        .unwrap_or_else(|_| panic!("{answer}"))
}

async fn wait_for(label: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_corrupt_local_job_entry_ends_its_command_and_closes_its_pipes_while_another_job_continues() {
    let scratch = TestTempDir::new("hr-job-reject");
    let record = scratch.join("record");
    let mut env = ready_codex(&scratch, &record);
    env.push((
        "CHARIOX_WAKE_SCHEDULER_STALL_FILE",
        scratch.join("wake-stall"),
    ));
    let kernel = start_laptop_kernel(&scratch, &env);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(corrupt_local_job_drill(&kernel, &record));
}

#[cfg(target_os = "linux")]
async fn corrupt_local_job_drill(kernel: &Kernel, record: &Path) {
    struct KillOnDrop(i32);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if self.0 > 1 && unsafe { libc::kill(self.0, 0) } == 0 {
                unsafe { libc::kill(self.0, libc::SIGKILL) };
            }
        }
    }

    let mut socket = connect(kernel, Duration::from_secs(60)).await;
    let project = kernel.scratch.join("project");
    let (room, task) = open_job_room(&mut socket, &project, record).await;

    let corrupt = job_tool(
        record,
        "start-corrupt",
        "chariox.jobs.run",
        json!({
            "work_id": task,
            "origin_prompt_id": task,
            "timeout_s": 150,
            "wait_s": 1,
            "command": [
                "/bin/sh",
                "-c",
                "(setsid sleep 60 </dev/null >/dev/null 2>&1 & echo $! > detached.pid); echo $$ > corrupt.pid; printf 'corrupt-before\\n'; while [ ! -f never ]; do sleep 0.05; done"
            ],
        }),
    )
    .await;
    assert_eq!(corrupt["placement"], "local", "{corrupt}");
    let corrupt_job = corrupt["job_id"].as_str().unwrap().to_string();

    let healthy = job_tool(
        record,
        "start-healthy",
        "chariox.jobs.run",
        json!({
            "work_id": task,
            "origin_prompt_id": task,
            "timeout_s": 150,
            "wait_s": 1,
            "command": [
                "/bin/sh",
                "-c",
                "printf 'healthy-before\\n'; echo $$ > healthy.pid; while [ ! -f finish ]; do sleep 0.05; done; printf 'healthy-after\\n'; exit 3"
            ],
        }),
    )
    .await;
    assert_eq!(healthy["placement"], "local", "{healthy}");
    let healthy_job = healthy["job_id"].as_str().unwrap().to_string();

    wait_for("both local jobs start", || {
        project.join("corrupt.pid").exists()
            && project.join("detached.pid").exists()
            && project.join("healthy.pid").exists()
    })
    .await;
    let corrupt_pid: i32 = std::fs::read_to_string(project.join("corrupt.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let detached_pid: i32 = std::fs::read_to_string(project.join("detached.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let _cleanup_corrupt = KillOnDrop(corrupt_pid);
    let _cleanup_detached = KillOnDrop(detached_pid);
    let healthy_pid = std::fs::read_to_string(project.join("healthy.pid")).unwrap();

    let corrupt_args = json!({ "work_id": task, "origin_prompt_id": task, "job_id": corrupt_job });
    let healthy_args = json!({ "work_id": task, "origin_prompt_id": task, "job_id": healthy_job });
    assert_eq!(
        job_tool(
            record,
            "before-corrupt",
            "chariox.jobs.status",
            corrupt_args.clone()
        )
        .await["state"],
        "running"
    );
    assert_eq!(
        job_tool(
            record,
            "before-healthy",
            "chariox.jobs.status",
            healthy_args.clone()
        )
        .await["state"],
        "running"
    );

    std::fs::write(record.join("swap"), "").unwrap();
    // Hold wake recovery until we verify hot_reload::receive() itself cleaned up the rejected job.
    let wake_stall = kernel.scratch.join("wake-stall");
    std::fs::write(&wake_stall, "").unwrap();

    let installed = kernel.scratch.join("bin/chariox-kernel");
    let real = installed.with_file_name("chariox-kernel-next");
    let captured_fds = kernel.scratch.join("corrupt-job-fds.json");
    let helper = kernel.scratch.join("corrupt-job.py");
    std::fs::write(
        &helper,
        r#"import json, os, sys
path, bad_job, out_fds = sys.argv[1], sys.argv[2], sys.argv[3]
with open(path) as fh:
    doc = json.load(fh)
targets = {}
for entry in doc.get("local_jobs", []):
    if entry.get("job") == bad_job:
        fds = [entry.get("state_fd"), entry.get("log_fd")]
        streams = (entry.get("exec") or {}).get("streams") or {}
        fds.extend([streams.get("stdout"), streams.get("stderr")])
        for fd in fds:
            if isinstance(fd, int) and fd > 2:
                try:
                    targets[str(fd)] = os.readlink(f"/proc/self/fd/{fd}")
                except OSError:
                    pass
        entry["wake"] = 12345
with open(out_fds, "w") as fh:
    json.dump(targets, fh)
with open(path, "w") as fh:
    json.dump(doc, fh)
"#,
    )
    .unwrap();
    install(
        |staged| {
            std::fs::copy(&installed, staged).unwrap();
        },
        &real,
    );
    let wrapper = format!(
        "#!/bin/sh\nif [ -n \"$CHARIOX_HANDOVER\" ]; then\npython3 {} \"$CHARIOX_HANDOVER\" {corrupt_job:?} {}\nfi\nexec {} \"$@\"\n",
        helper.display(),
        captured_fds.display(),
        real.display(),
    );
    install(
        |staged| std::fs::write(staged, &wrapper).unwrap(),
        &installed,
    );

    let kernel_pid = kernel.child.id() as i32;
    unsafe { libc::kill(kernel_pid, libc::SIGUSR2) };
    closed_by_the_old_program(socket).await;
    socket = connect(kernel, Duration::from_secs(60)).await;

    // Before wake recovery runs, hot_reload::receive() must have already ended both the root
    // command and its detached descendant, and closed all of the rejected job's descriptors.
    wait_for("rejected local job root exits", || unsafe {
        libc::kill(corrupt_pid, 0) != 0
    })
    .await;
    let detached_deadline = Instant::now() + Duration::from_secs(5);
    while unsafe { libc::kill(detached_pid, 0) } == 0 {
        assert!(
            Instant::now() < detached_deadline,
            "detached descendant {detached_pid} of rejected local job kept running"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let captured_map: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(&captured_fds).unwrap()).unwrap();
    assert!(
        captured_map.len() >= 3,
        "expected state_fd, log_fd and output pipes in captured rejected job fds: {captured_map:?}"
    );
    let fd_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let entries = match std::fs::read_dir(format!("/proc/{kernel_pid}/fd")) {
            Ok(entries) => entries,
            // Non-root CI cannot inspect /proc/<pid>/fd of a non-dumpable kernel; root still checks.
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => break,
            Err(error) => panic!("cannot read /proc/{kernel_pid}/fd: {error}"),
        };
        let live_targets: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .map(|target| target.display().to_string())
            .collect();
        let leaked: Vec<(&String, &str)> = captured_map
            .iter()
            .filter_map(|(fd, target)| {
                let target = target.as_str()?;
                live_targets
                    .iter()
                    .any(|open| open == target)
                    .then_some((fd, target))
            })
            .collect();
        if leaked.is_empty() {
            break;
        }
        assert!(
            Instant::now() < fd_deadline,
            "rejected local job descriptors stayed open in kernel {kernel_pid}: {leaked:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let healthy_after = job_tool(
        record,
        "after-healthy",
        "chariox.jobs.status",
        healthy_args.clone(),
    )
    .await;
    assert_eq!(healthy_after["state"], "running", "{healthy_after}");
    assert_eq!(
        std::fs::read_to_string(project.join("healthy.pid")).unwrap(),
        healthy_pid
    );

    // Let wake recovery settle the rejected job with a clear ended result.
    std::fs::remove_file(wake_stall).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut poll = 0;
    let corrupt_finished = loop {
        poll += 1;
        let status = job_tool(
            record,
            &format!("corrupt-finished-{poll}"),
            "chariox.jobs.status",
            corrupt_args.clone(),
        )
        .await;
        if status["state"] == "finished" {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "rejected local job never got an ended result: {status}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(
        corrupt_finished["result"]["outcome"], "machine_lost",
        "{corrupt_finished}"
    );
    assert!(
        corrupt_finished["result"]["output_tail"]
            .as_str()
            .is_some_and(|text| text.contains("The kernel restart interrupted this local job.")),
        "{corrupt_finished}"
    );

    // Finish the healthy job and confirm it kept all output across the partial rejection.
    std::fs::write(project.join("finish"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut poll = 0;
    let healthy_finished = loop {
        poll += 1;
        let status = job_tool(
            record,
            &format!("healthy-finished-{poll}"),
            "chariox.jobs.status",
            healthy_args.clone(),
        )
        .await;
        if status["state"] == "finished" {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "healthy local job never finished: {status}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(
        healthy_finished["result"]["outcome"], "completed",
        "{healthy_finished}"
    );
    assert_eq!(
        healthy_finished["result"]["exit_code"], 3,
        "{healthy_finished}"
    );
    assert_eq!(
        healthy_finished["result"]["output_tail"], "healthy-before\nhealthy-after\n",
        "{healthy_finished}"
    );

    let _ = request(
        &mut socket,
        json!({"GetSessionState": { "session_id": room }}),
    )
    .await;
    std::fs::write(record.join("go"), "").unwrap();
}
