use super::*;
use crate::provider::*;

pub(super) type Fixture = (
    KernelRuntimeState,
    RuntimeProviderRun,
    AgentTaskExecution,
    crate::test_support::TestWorktree,
);

pub(super) async fn fixture() -> Fixture {
    fixture_with(crate::config::DaemonConfig::for_tests()).await
}

pub(super) async fn fixture_with(config: crate::config::DaemonConfig) -> Fixture {
    fixture_inner(config, false).await.0
}

/// A parent, as `fixture`, and a sub-agent of it with a task of its own in the same turn.
async fn fixture_with_child() -> (Fixture, AgentTaskExecution) {
    let (fixture, child) = fixture_inner(crate::config::DaemonConfig::for_tests(), true).await;
    (fixture, child.expect("the child's task"))
}

async fn fixture_inner(
    config: crate::config::DaemonConfig,
    with_child: bool,
) -> (Fixture, Option<AgentTaskExecution>) {
    let worktree = crate::test_support::TestWorktree::new("offload-job-entry");
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex")),
        )
        .unwrap();
    let mut request =
        LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "test-model")
            .with_agent_id(agent.id())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo)
            .with_client_interface(ProviderClientInterface::Chariox);
    request.write_access_mode = ProviderWriteAccessMode::Unrestricted;
    let mut run = RuntimeProviderRun::new(
        format!("offload-test-run-{}", rand::random::<u64>()),
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "offload-job-test".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: BTreeMap::new(),
            pty_env_remove: vec![],
            working_directory: Some(worktree.path().to_owned()),
            structured_endpoint: None,
        },
    );
    let ledger::Outcome::Task(task) = app
        .durable_state_store()
        .agent_lifecycle(ledger::Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: "offload-test-turn".into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("task required")
    };
    let child_task = with_child.then(|| {
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("child")
                    .with_parent_agent_id(agent.id()),
            )
            .unwrap();
        let ledger::Outcome::Task(task) = app
            .durable_state_store()
            .agent_lifecycle(ledger::Operation::Begin {
                owner: session.owner_user_id().into(),
                room: session.id().into(),
                agent: child.id().into(),
                prompt: "offload-child-turn".into(),
                run: Some(run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("child task required")
        };
        task
    });
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let state = router.runtime_state().with_job_router(router);
    // As at startup, recovery reaches the job gateway through the router.
    let router = state.job_router.clone().unwrap();
    state.bind_job_recovery(&router);
    ((state, run, task, worktree), child_task)
}

#[tokio::test]
async fn offload_job_local_completion_has_durable_result_and_log() {
    let (state, run, task, _worktree) = fixture().await;
    let result = state.dispatch_job_tool(Some(&run), "chariox.jobs.run", &serde_json::json!({"command":["/bin/sh","-c","printf 'job-done\\n'; exit 7"],"wait_s":5}), &task).await.unwrap();
    assert_eq!(result["placement"], "local");
    assert_eq!(result["result"]["exit_code"], 7);
    assert_eq!(result["result"]["outcome"], "completed");
    assert!(result["result"]["output_tail"]
        .as_str()
        .unwrap()
        .contains("job-done"));
    assert!(Path::new(result["result"]["log"].as_str().unwrap()).exists());
    let status = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.status",
            &serde_json::json!({"job_id":result["job_id"]}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(status["result"], result["result"]);
    let wake_id = state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .read(result["job_id"].as_str().unwrap())
        .unwrap()
        .wake_id;
    assert_eq!(
        state
            .owned
            .durable_state_store
            .agent_wake(&wake_id)
            .unwrap()
            .unwrap()
            .state,
        "exited"
    );
}

#[tokio::test]
async fn job_accepts_an_absolute_directory_inside_the_active_workspace() {
    let (state, run, task, worktree) = fixture().await;
    let selected = worktree.path().canonicalize().unwrap().join("build space");
    std::fs::create_dir(&selected).unwrap();
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/pwd"],"cwd":selected,"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(result["result"]["exit_code"], 0, "{result}");
    assert_eq!(
        result["result"]["output_tail"].as_str().unwrap().trim(),
        selected.to_str().unwrap()
    );

    let outside = crate::test_support::TestWorktree::new("unrelated-job-directory");
    let link = worktree.path().join("unrelated");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    for directory in [outside.path(), link.as_path()] {
        let error = state
            .dispatch_job_tool(
                Some(&run),
                "chariox.jobs.run",
                &serde_json::json!({"command":["/bin/pwd"],"cwd":directory,"wait_s":10}),
                &task,
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("inside the agent's workspace"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn offload_job_time_limit_stops_owned_command() {
    let (state, run, task, _worktree) = fixture().await;
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/sleep","30"],"timeout_s":1,"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(result["result"]["outcome"], "time_limit");
}

#[test]
fn offload_job_request_rejects_env_values_and_escaping_paths() {
    for value in [
        serde_json::json!({"command":["echo"],"env":["TOKEN=value"]}),
        serde_json::json!({"command":["echo"],"cwd":"../escape"}),
        serde_json::json!({"command":["echo"],"outputs":["/etc/passwd"]}),
        serde_json::json!({"command":["echo"],"wait_s":601}),
    ] {
        let request = serde_json::from_value::<RunJobRequest>(value).unwrap();
        assert!(validate(&request).is_err());
    }
}

pub(super) struct Worker {
    pub(super) router: crate::runtime::router::CommandRouter,
    pub(super) home: PathBuf,
}
impl crate::room_exec::gateway_placement::GrantedSend for Worker {
    fn send<'a>(
        &'a self,
        id: String,
        request: &'a LocalDaemonRequest,
    ) -> crate::room_exec::gateway_placement::SendFuture<'a> {
        Box::pin(async move {
            if matches!(request, LocalDaemonRequest::StatKernelFile(crate::local::StatKernelFileRequest { path, .. }) if path == "~/")
            {
                return Ok(serde_json::to_value(LocalDaemonResponse::KernelFileStat {
                    stat: crate::local::KernelFileStat {
                        path: self.home.to_string_lossy().into_owned(),
                        exists: true,
                        kind: Some(crate::local::KernelFileKind::Directory),
                        size: None,
                        modified_ms: None,
                        revision: None,
                        mode: Some(0o755),
                        sha256: None,
                        partial_size: None,
                        partial_upload_id: None,
                    },
                })
                .unwrap());
            }
            let mut command =
                crate::runtime::command::KernelCommand::from_local_request(id, None, None, request);
            command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
            command.caller.user_id = Some(
                self.router
                    .runtime_state()
                    .owned
                    .config_projection
                    .local_owner_user_id(),
            );
            self.router
                .dispatch(command, request.clone())
                .await
                .map(|response| serde_json::to_value(response).unwrap())
                .map_err(|error| {
                    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
                    crate::runtime::kernel_gateway::GatewayError::Remote {
                        name: "worker".into(),
                        code: mapped.code,
                        message: mapped.message,
                        retryable: mapped.retryable,
                    }
                })
        })
    }
}

#[tokio::test]
async fn offload_job_remote_upload_exec_environment_artifact_and_conflict_return() {
    use crate::local::{JobCommand, JobNeeds};
    let source = crate::test_support::TestWorktree::new("offload-source");
    let home = crate::test_support::TestWorktree::new("offload-worker-home");
    std::fs::write(source.path().join("source.txt"), b"base").unwrap();
    std::fs::write(source.path().join(".env"), b"not-uploaded").unwrap();
    let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        2,
    );
    let worker = Arc::new(Worker {
        router,
        home: home.path().to_owned(),
    });
    let record = Record { job_id: "job-remote-test".into(), wake_id: "wake-remote-test".into(), registration_id: "completion-wake-remote-test".into(), room_id: "home-room".into(), agent_id: "home-agent".into(), agent_run_id: None, request: RunJobRequest { command: JobCommand::Argv(vec!["/bin/sh".into(), "-c".into(), "printf remote > source.txt; mkdir -p target; printf artifact > target/build.bin; printf '%s' \"$NAMED\"".into()]), cwd: None, env: vec!["NAMED".into()], needs: JobNeeds::default(), timeout_s: 30, wait_s: 0, outputs: vec!["target/*.bin".into()], machine: None, machine_only: false }, workspace: source.path().to_owned(), cwd: source.path().to_owned(), placement: JobPlacement::Remote, started_at_ms: crate::session::unix_epoch_ms(), running_at_ms: None, state: "uploading".into(), allocation_ref: None, capability_revision: None, machine_label: Some("offload-test".into()), held_kernel_id: None, address: Some("2001:db8::1".into()), result: None, exec_id: None, class_id: None, rate_per_minute: None, estimate_micros: None, deleted: false, remote_available: true, remote_refusal: None, estimated_minutes: None, memory_mib: None, remote: RemoteStage::Idle, cancel_cause: None, for_a_guest: None, };
    let workspace = record.transfer_workspace().unwrap();
    let base = workspace.snapshot(&record.request.outputs).unwrap();
    let upload = workspace.snapshot(&[]).unwrap();
    let (_cancel, cancelled) = watch::channel(false);
    let located = remote::Remote::locate(worker.clone(), &record.job_id)
        .await
        .unwrap();
    let remote = remote::Remote::prepare(worker, &record, &located, &upload, &cancelled)
        .await
        .unwrap();
    let root = located.root;
    assert!(!Path::new(&root).join(".env").exists());
    let exec = remote
        .open(
            validate(&record.request).unwrap(),
            Some(JobNeeds::default()),
            "test-command",
        )
        .await
        .unwrap();
    let input = serde_json::json!({"argv":validate(&record.request).unwrap(),"env":{"NAMED":"selected-entry"},"job_id":record.job_id}).to_string() + "\n";
    let next = remote.write(&exec, 0, input.as_bytes()).await.unwrap();
    remote.close_stdin(&exec, next).await.unwrap();
    let mut cursor = 0;
    let mut bytes = vec![];
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let page = remote.read(&exec, cursor).await.unwrap();
            cursor = page.next_cursor;
            for chunk in page.chunks {
                bytes.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(chunk.data_base64)
                        .unwrap(),
                );
            }
            if let Some(outcome) = page.outcome {
                assert_eq!(outcome, crate::room_exec::ExecOutcome::Exited { code: 0 });
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(bytes, b"selected-entry");
    std::fs::write(source.path().join("source.txt"), b"local edit").unwrap();
    let (files, conflicts) = remote
        .return_files(&root, &record, &base, &upload)
        .await
        .unwrap();
    assert_eq!(conflicts, ["source.txt"]);
    assert_eq!(files, ["target/build.bin"]);
    assert_eq!(
        std::fs::read(source.path().join("source.txt")).unwrap(),
        b"local edit"
    );
    assert_eq!(
        std::fs::read(
            source
                .path()
                .join(".chariox/jobs/job-remote-test/conflicts/source.txt")
        )
        .unwrap(),
        b"remote"
    );
    assert_eq!(
        std::fs::read(source.path().join("target/build.bin")).unwrap(),
        b"artifact"
    );
}

#[tokio::test]
async fn offload_job_live_output_tail_preserves_lines_and_utf8() {
    let (state, run, task, _worktree) = fixture().await;
    let long_line = "'a' * (6 * 1024 - 1) + 'é' + 'x' * (64 * 1024 - 2)";
    for (output, last_line, expected) in [
        (
            "'a' * 70000 + '\\nfirst\\nsecond'".into(),
            "second\n",
            "first\nsecond\n".into(),
        ),
        (
            long_line.to_owned(),
            "x\n",
            format!("{}\n", "x".repeat(TAIL_BYTES - 2)),
        ),
    ] {
        let script = format!("import time; print({output}, flush=True); time.sleep(60)");
        let job = state
            .dispatch_job_tool(
                Some(&run),
                "chariox.jobs.run",
                &serde_json::json!({"command":["python3","-c",script],"wait_s":0}),
                &task,
            )
            .await
            .unwrap();
        let args = serde_json::json!({"job_id":job["job_id"]});
        let observed = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let status = state
                    .dispatch_job_tool(Some(&run), "chariox.jobs.status", &args, &task)
                    .await
                    .unwrap();
                assert!(
                    status["result"].is_null(),
                    "job finished before publishing live output"
                );
                if let Some(tail) = status["output_tail"]
                    .as_str()
                    .filter(|tail| tail.ends_with(last_line))
                {
                    break tail.to_owned();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        state
            .dispatch_job_tool(Some(&run), "chariox.jobs.cancel", &args, &task)
            .await
            .unwrap();
        let observed = observed.expect("running job did not publish a non-empty output tail");
        assert!(
            observed == expected,
            "expected {} bytes of exact output, got {} bytes",
            expected.len(),
            observed.len()
        );
    }
}

#[tokio::test]
async fn offload_job_large_output_has_durable_completion_and_bounded_manifest_receipt() {
    let (state, run, task, _worktree) = fixture().await;
    let value = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({
                "command":["python3", "-c", "print('x' * 70000)"], "wait_s":10
            }),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(value["result"]["exit_code"], 0);
    assert_eq!(
        value["result"]["output_tail"].as_str().unwrap().len(),
        TAIL_BYTES
    );
    let record = state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .read(value["job_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        state
            .owned
            .durable_state_store
            .agent_wake(&record.wake_id)
            .unwrap()
            .unwrap()
            .state,
        "exited"
    );
    let mut result = record.result.clone().unwrap();
    result.files_back = (0..10000)
        .map(|n| format!("artifacts/{n:08}/{}", "a".repeat(100)))
        .collect();
    let payload = completion_payload(&record, &result);
    assert!(serde_json::to_vec(&payload).unwrap().len() <= 192 * 1024);
    assert_eq!(payload["result_truncated"], true);
    assert_eq!(payload["files_back_count"], 10000);
    assert_eq!(payload["read_full_result"]["tool"], "chariox.jobs.status");
    assert_eq!(
        payload["result"]["output_tail"],
        value["result"]["output_tail"]
    );
}

#[tokio::test]
async fn offload_job_acquisition_receipt_survives_yield_and_ended_native_turn_but_not_cancel() {
    let (state, mut run, task, _worktree) = fixture().await;
    let value = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({
                "command":["/bin/sleep", "30"]
            }),
            &task,
        )
        .await
        .unwrap();
    let id = value["job_id"].as_str().unwrap();
    let record = state.job_wake_driver.as_ref().unwrap().read(id).unwrap();
    state
        .owned
        .durable_state_store
        .agent_lifecycle(ledger::Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![record.registration_id.clone()],
            cursor: 0,
            deadline: None,
            reason: "waiting for job".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    state
        .owned
        .durable_state_store
        .agent_lifecycle(ledger::Operation::Settle {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            prompt: task.prompt_id.clone(),
            run: run.id().into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    state
        .owned
        .provider_store
        .mark_run_ended_provider_only(&task.room_id, run.id())
        .unwrap();
    run.mark_ended();
    state.owned.provider_run_projection.update(run.clone());
    assert!(state.watched_process_run(run.id()).is_err());
    let subject = state.job_acquisition_subject(id).unwrap();
    assert_eq!(
        (&subject.0, &subject.1, &subject.2),
        (&task.room_id, &task.agent_id, &task.owner_user_id)
    );
    let owner = crate::runtime::command::KernelCaller {
        connection_class: Some(crate::local::KernelConnectionClass::Terminal),
        user_id: Some(task.owner_user_id.clone()),
        ..crate::runtime::command::KernelCaller::default()
    };
    assert!(state.cancel_session_job(&task.room_id, &owner, id).unwrap());
    assert!(state.job_acquisition_subject(id).is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        while state
            .job_wake_driver
            .as_ref()
            .unwrap()
            .read(id)
            .unwrap()
            .result
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn offload_job_runtime_budget_starts_after_queue_admission() {
    let (state, run, task, worktree) = fixture().await;
    // The job fits the machine and must wait: another command holds all of its memory.
    let admission = crate::runtime::process_resources::LaunchAdmission::default();
    let _busy = admission
        .reserve_with_memory(
            "other-job",
            &["cat".into()],
            worktree.path(),
            true,
            // The host's live headroom can exceed the configured command pool.
            u64::MAX,
        )
        .unwrap();
    let value = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({
                "command":["/bin/true"], "needs":{"memory_gib":1}, "timeout_s":1
            }),
            &task,
        )
        .await
        .unwrap();
    let id = value["job_id"].as_str().unwrap();
    let driver = state.job_wake_driver.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver.read(id).unwrap().state != "queued" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(1250)).await;
    let held = driver.read(id).unwrap();
    assert!(
        held.result.is_none(),
        "queue wait must not consume command runtime"
    );
    assert_eq!(held.state, "queued");
    assert!(held.running_at_ms.is_none());
    let owner = crate::runtime::command::KernelCaller {
        connection_class: Some(crate::local::KernelConnectionClass::Terminal),
        user_id: Some(task.owner_user_id.clone()),
        ..crate::runtime::command::KernelCaller::default()
    };
    assert!(state
        .start_session_job_now(&task.room_id, &owner, id)
        .unwrap());
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(result) = driver.read(id).unwrap().result {
                break result;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(result.outcome, JobOutcome::Completed);
    assert_eq!(result.exit_code, Some(0));
}

#[tokio::test]
async fn offload_job_duration_estimate_counts_completed_records_once_not_artifact_directories() {
    let (state, run, task, _workspace) = fixture().await;
    let request = serde_json::json!({"command":["/bin/true"],"wait_s":5});
    let first = state
        .dispatch_job_tool(Some(&run), "chariox.jobs.run", &request, &task)
        .await
        .unwrap();
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut first = driver.read(first["job_id"].as_str().unwrap()).unwrap();
    assert_eq!(first.result.as_ref().unwrap().exit_code, Some(0));
    first.result.as_mut().unwrap().duration_ms = 1000;
    driver.save(&first).unwrap();
    assert!(driver
        .path(&first.job_id)
        .unwrap()
        .with_extension("")
        .is_dir());
    let mut next = first.clone();
    next.job_id = "job-next".into();
    next.result = None;
    assert_eq!(
        state.job_duration_estimate(&next),
        None,
        "one successful record plus its output directory is only one run"
    );
    let second = state
        .dispatch_job_tool(Some(&run), "chariox.jobs.run", &request, &task)
        .await
        .unwrap();
    let mut second = driver.read(second["job_id"].as_str().unwrap()).unwrap();
    second.started_at_ms = first.started_at_ms + 1;
    second.result.as_mut().unwrap().duration_ms = 1200;
    driver.save(&second).unwrap();
    assert_eq!(state.job_duration_estimate(&next), Some(1100));
}

#[tokio::test]
async fn offload_job_runs_while_other_agents_fill_the_rooms_exec_records() {
    let (state, run, task, worktree) = fixture().await;
    let execs = &state.owned.room_execs;
    let held: Vec<String> = (0..16)
        .map(|_| {
            execs
                .open_as(
                    &task.room_id,
                    &task.owner_user_id,
                    worktree.path(),
                    &["/bin/sleep".to_string(), "60".to_string()],
                    None,
                    Some("another-agent".into()),
                )
                .unwrap()
        })
        .collect();
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/sh","-c","exit 0"],"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    for id in &held {
        execs.close(&task.room_id, id).unwrap();
    }
    assert_eq!(result["result"]["outcome"], "completed", "{result}");
    assert_eq!(result["result"]["exit_code"], 0, "{result}");
}

#[test]
fn offload_job_command_that_ended_without_a_status_says_why() {
    let notice = super::execute::failed_end_notice(&crate::room_exec::ExecOutcome::Failed {
        message: "provider launch refused the directory".into(),
    })
    .expect("a failed end has a notice");
    assert!(
        notice.contains("without an exit status") && notice.contains("refused the directory"),
        "{notice}"
    );
    assert_eq!(
        super::execute::failed_end_notice(&crate::room_exec::ExecOutcome::Exited { code: 3 }),
        None
    );
}

#[tokio::test]
async fn job_admission_ignores_running_ordinary_pipes() {
    // Live ordinary commands fill the limit here; finished ones are the next test.
    let (state, run, task, worktree) = fixture().await;
    let execs = &state.owned.room_execs;
    let mut held = Vec::new();
    for _ in 0..64 {
        let id = execs
            .open_as(
                &task.room_id,
                &task.owner_user_id,
                worktree.path(),
                &["/bin/sleep".to_string(), "60".to_string()],
                None,
                Some("another-agent".into()),
            )
            .unwrap();
        held.push(id);
    }
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/sh","-c","exit 0"],"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    for id in &held {
        execs.close(&task.room_id, id).unwrap();
    }
    assert_ne!(result["result"]["outcome"], "outside_end", "{result}");
    assert!(result["job_id"].as_str().is_some(), "{result}");
}

#[tokio::test]
async fn offload_job_failure_notice_is_kept_after_a_line_over_one_mib_without_a_newline() {
    use base64::Engine as _;
    let (state, run, task, _workspace) = fixture().await;
    let started = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/true"],"wait_s":5}),
            &task,
        )
        .await
        .unwrap();
    let driver = state.job_wake_driver.as_ref().unwrap();
    let record = driver.read(started["job_id"].as_str().unwrap()).unwrap();
    let mut output = super::execute::Output::new(&state, &record).unwrap();
    let flood = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; 1024 * 1024 + 1]);
    let page = crate::room_exec::ExecOutput {
        chunks: vec![crate::room_exec::ExecChunk {
            cursor: 0,
            stream: crate::room_exec::ExecStream::Stdout,
            data_base64: flood,
        }],
        next_cursor: 1,
        outcome: Some(crate::room_exec::ExecOutcome::Failed {
            message: "provider launch refused the directory".into(),
        }),
    };
    output.page(&state, &record.room_id, &page).unwrap();
    output
        .notice(
            &state,
            &record.room_id,
            &super::execute::failed_end_notice(page.outcome.as_ref().unwrap()).unwrap(),
        )
        .unwrap();
    let logged = std::fs::read_to_string(&output.log).unwrap();
    for text in [&output.tail, &logged] {
        assert!(text.contains("refused the directory"), "{text}");
        assert!(!text.contains("xxxx"), "the long line stays withheld");
    }
}

#[tokio::test]
async fn job_admission_ignores_retained_ordinary_pipes() {
    let (state, run, task, worktree) = fixture().await;
    let execs = &state.owned.room_execs;
    let mut held = Vec::new();
    for _ in 0..64 {
        let id = execs
            .open_as(
                &task.room_id,
                &task.owner_user_id,
                worktree.path(),
                &["/bin/true".to_string()],
                None,
                Some("another-agent".into()),
            )
            .unwrap();
        held.push(id);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while execs
        .list(&task.room_id)
        .iter()
        .any(|exec| exec.state != crate::room_exec::ExecState::Finished)
    {
        assert!(std::time::Instant::now() < deadline, "commands never ended");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/sh","-c","exit 0"],"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    // The reply's remedy must work: closing the records it names lets the job run.
    for id in &held {
        execs.close(&task.room_id, id).unwrap();
    }
    assert_eq!(result["result"]["outcome"], "completed", "{result}");
    assert_eq!(result["result"]["exit_code"], 0, "{result}");
    let rerun = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/sh","-c","exit 0"],"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(rerun["result"]["outcome"], "completed", "{rerun}");
}

/// Row 2775: `chariox.jobs.run` stores whose words started the job, in the job's record and with its
/// running process.
#[tokio::test]
async fn a_job_stores_whose_words_started_it() {
    for guest in [false, true] {
        let (state, run, task, _worktree) = fixture().await;
        if guest {
            let session = state
                .owned
                .session_store
                .get_session(&task.room_id)
                .unwrap();
            state
                .owned
                .prompt_state_owner
                .submit_prompt_of_stopped_start(
                    &session,
                    crate::session::PromptQueueItem::new(
                        &task.prompt_id,
                        "guest-attachment",
                        &task.agent_id,
                        "run it",
                        crate::session::PromptStatus::Running,
                    ),
                )
                .unwrap();
            state
                .note_someone_writes(
                    &task.room_id,
                    &task.agent_id,
                    Ok((crate::session::PromptWriter::Guest, None)),
                )
                .expect("the turn runs");
        }
        let started = state
            .dispatch_job_tool(
                Some(&run),
                "chariox.jobs.run",
                &serde_json::json!({"command":["/bin/sleep","60"],"wait_s":1}),
                &task,
            )
            .await
            .unwrap();
        let id = started["job_id"].as_str().unwrap();
        let record = state.job_driver().unwrap().read(id).unwrap();
        assert_eq!(record.for_a_guest, Some(guest));
        let exec_id = record.exec_id.expect("the job runs");
        assert_eq!(
            state.running_job(&exec_id).unwrap().for_a_guest,
            Some(guest)
        );
        // Row 2823: it approves a sign-in unless a guest's words started it, and pairs nothing.
        let mut caller = crate::runtime::command::KernelCaller::for_source(
            &crate::runtime::command::KernelCommandSource::LocalCli,
        );
        caller.background_work = Some(exec_id);
        for (request, may) in [
            (
                serde_json::json!({"ApproveCloudRelayLogin": {"user_code": "ABCD-EFGH"}}),
                !guest,
            ),
            (serde_json::json!({"CreateTerminalPairingLink": {}}), false),
            (
                serde_json::json!({"JoinKernelLink": {"link": "a-link"}}),
                false,
            ),
        ] {
            let request = serde_json::from_value(request).unwrap();
            assert_eq!(
                state
                    .refuse_owners_rights_to_guests_work(&caller, &request)
                    .is_ok(),
                may,
                "a guest's job: {guest}, {request:?}"
            );
        }
        state
            .dispatch_job_tool(
                Some(&run),
                "chariox.jobs.cancel",
                &serde_json::json!({ "job_id": id }),
                &task,
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn job_admission_ignores_active_jobs_pipe_count() {
    let (state, run, task, worktree) = fixture().await;
    let execs = &state.owned.room_execs;
    let mut held = Vec::new();
    for _ in 0..64 {
        let id = execs
            .open_job_as(
                &task.room_id,
                &task.owner_user_id,
                worktree.path(),
                &["/bin/sleep".to_string(), "60".to_string()],
                &crate::local::JobNeeds::default(),
                None,
                Some(task.agent_id.clone()),
                None,
            )
            .unwrap();
        held.push(id);
    }
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/sh","-c","exit 0"],"wait_s":10}),
            &task,
        )
        .await
        .unwrap();
    for id in &held {
        execs.close(&task.room_id, id).unwrap();
    }
    assert!(result["job_id"].as_str().is_some(), "{result}");
    assert_ne!(result["result"]["outcome"], "outside_end", "{result}");
}

// TL6: a job the agent's time limit cancelled says so, and an earlier cancel by the agent does not.
#[tokio::test]
async fn a_job_cancelled_by_its_agents_limit_says_so_in_its_status() {
    let (state, run, task, _worktree) = fixture().await;
    let start = || async {
        state
            .dispatch_job_tool(
                Some(&run),
                "chariox.jobs.run",
                &serde_json::json!({"command":["/bin/sleep","30"],"wait_s":1}),
                &task,
            )
            .await
            .unwrap()["job_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (cancelled_by_agent, cancelled_by_limit) = (start().await, start().await);
    state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.cancel",
            &serde_json::json!({ "job_id": cancelled_by_agent }),
            &task,
        )
        .await
        .unwrap();
    state
        .owned
        .durable_state_store
        .agent_lifecycle(ledger::Operation::SetDeadline {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            deadline: Some(crate::session::unix_epoch_ms() + 300),
        })
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let _ = state
        .tick_agent_deadlines(crate::session::unix_epoch_ms())
        .await;
    let status = |id: String| {
        let (state, run, task) = (&state, &run, &task);
        async move {
            for _ in 0..50 {
                let status = state
                    .dispatch_job_tool(
                        Some(run),
                        "chariox.jobs.status",
                        &serde_json::json!({ "job_id": id }),
                        task,
                    )
                    .await
                    .unwrap();
                if status["result"].is_object() {
                    return status;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            panic!("job {id} never saved a result");
        }
    };
    let by_limit = status(cancelled_by_limit).await;
    assert_eq!(by_limit["result"]["outcome"], "cancelled", "{by_limit}");
    assert_eq!(
        by_limit["cancelled_by"]["reason"], "the agent's time limit ended",
        "{by_limit}"
    );
    assert!(by_limit["cancelled_by"]["at_ms"].is_u64());
    assert!(by_limit["cancelled_by"]["next_step"]
        .as_str()
        .unwrap()
        .contains("agent deadline"));
    let by_agent = status(cancelled_by_agent.clone()).await;
    assert!(
        by_agent.get("cancelled_by").is_none(),
        "the agent's own cancel is not the limit's: {by_agent}"
    );
    // The cause was saved with the result: clearing the limit and a kernel restart (which
    // empties what the driver kept in memory) change neither answer.
    state
        .owned
        .durable_state_store
        .agent_lifecycle(ledger::Operation::SetDeadline {
            room: task.room_id.clone(),
            agent: task.agent_id.clone(),
            deadline: None,
        })
        .unwrap();
    state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .cancel_causes
        .lock()
        .unwrap()
        .clear();
    let reread = |id: String| {
        let (state, run, task) = (&state, &run, &task);
        async move {
            state
                .dispatch_job_tool(
                    Some(run),
                    "chariox.jobs.status",
                    &serde_json::json!({ "job_id": id }),
                    task,
                )
                .await
                .unwrap()
        }
    };
    let limit_id = by_limit["job_id"].as_str().unwrap().to_owned();
    assert_eq!(
        reread(limit_id).await["cancelled_by"]["reason"],
        "the agent's time limit ended",
        "a cleared limit keeps its cause"
    );
    assert!(
        reread(cancelled_by_agent)
            .await
            .get("cancelled_by")
            .is_none(),
        "the agent's own cancel is still its own"
    );
    // A job id without a saved result names the likely reasons and the next step.
    let missing = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.status",
            &serde_json::json!({ "job_id": "job-nothing" }),
            &task,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        missing.contains("no saved result") && missing.contains("chariox.jobs.list"),
        "{missing}"
    );
}

// TL6: a parent reads the status of a sub-agent's job, and nobody else reads another agent's.
#[tokio::test]
async fn a_parent_reads_a_sub_agents_job_and_a_sub_agent_does_not_read_its_parents() {
    let ((state, run, parent_task, _worktree), child_task) = fixture_with_child().await;
    let job = |task: &AgentTaskExecution| {
        let (state, run) = (&state, &run);
        let task = task.clone();
        async move {
            state
                .dispatch_job_tool(
                    Some(run),
                    "chariox.jobs.run",
                    &serde_json::json!({"command":["/bin/sh","-c","printf 'out-of-the-job\\n'"],"wait_s":5}),
                    &task,
                )
                .await
                .unwrap()["job_id"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let status = |task: &AgentTaskExecution, id: &str| {
        let (state, run) = (&state, &run);
        let (task, id) = (task.clone(), id.to_owned());
        async move {
            state
                .dispatch_job_tool(
                    Some(run),
                    "chariox.jobs.status",
                    &serde_json::json!({ "job_id": id }),
                    &task,
                )
                .await
        }
    };
    let child_job = job(&child_task).await;
    let seen = status(&parent_task, &child_job).await.unwrap();
    assert_eq!(seen["agent"]["alias"], "child", "{seen}");
    assert!(
        seen["result"]["output_tail"]
            .as_str()
            .unwrap()
            .contains("out-of-the-job"),
        "{seen}"
    );
    let parent_job = job(&parent_task).await;
    let refused = status(&child_task, &parent_job).await.unwrap_err();
    assert!(refused.to_string().contains("no such job"), "{refused}");
}

/// Row 709: a job writes its scratch in its agent's own folder, not in the
/// kernel's TMPDIR, which may lie inside protected service state.
#[tokio::test]
async fn a_job_gets_its_agents_own_writable_tmpdir() {
    let (state, run, task, _worktree) = fixture().await;
    let result = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({
                "command":["/bin/sh","-c","touch \"$TMPDIR/written\" && printf %s \"$TMPDIR\""],
                "wait_s":10,
            }),
            &task,
        )
        .await
        .unwrap();
    assert_eq!(result["result"]["exit_code"], 0, "{result}");
    let own = crate::agent_temp::dir(&task.room_id, &task.agent_id).unwrap();
    let own = own.display().to_string();
    assert_eq!(
        result["result"]["output_tail"].as_str().unwrap().trim(),
        own,
        "{result}"
    );
    assert!(std::path::Path::new(&own).join("written").exists());
    crate::agent_temp::clear_agent(&task.room_id, &task.agent_id);
}
