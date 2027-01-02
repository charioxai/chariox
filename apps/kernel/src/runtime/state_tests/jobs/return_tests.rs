//! What a finished remote command sends back: file modes, and files that cannot be fetched yet.
use super::tests::Worker;
use super::*;
use crate::local::{JobCommand, JobNeeds};
use crate::room_exec::gateway_placement::GrantedSend;
use std::os::unix::fs::PermissionsExt;

pub(super) fn worker_kernel(home: &Path) -> Arc<Worker> {
    let app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    Arc::new(Worker {
        router: crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            2,
        ),
        home: home.to_owned(),
    })
}

pub(super) fn remote_record(source: &Path, script: &str, outputs: &[&str]) -> Record {
    Record {
        job_id: "job-return-test".into(),
        wake_id: "wake-return-test".into(),
        registration_id: "completion-wake-return-test".into(),
        room_id: "home-room".into(),
        agent_id: "home-agent".into(),
        agent_run_id: None,
        request: RunJobRequest {
            command: JobCommand::Argv(vec!["/bin/sh".into(), "-c".into(), script.into()]),
            cwd: None,
            env: vec![],
            needs: JobNeeds::default(),
            timeout_s: 30,
            wait_s: 0,
            outputs: outputs.iter().map(|pattern| (*pattern).into()).collect(),
            machine: None,
            machine_only: false,
        },
        workspace: source.to_owned(),
        cwd: source.to_owned(),
        placement: JobPlacement::Remote,
        started_at_ms: crate::session::unix_epoch_ms(),
        running_at_ms: None,
        state: "uploading".into(),
        allocation_ref: None,
        capability_revision: None,
        machine_label: Some("offload-test".into()),
        held_kernel_id: None,
        address: Some("2001:db8::1".into()),
        result: None,
        exec_id: None,
        class_id: None,
        rate_per_minute: None,
        estimate_micros: None,
        deleted: false,
        remote_available: true,
        remote_refusal: None,
        estimated_minutes: None,
        memory_mib: None,
        remote: RemoteStage::Idle,
        cancel_cause: None,
        for_a_guest: None,
    }
}

pub(super) struct FinishedCommand {
    pub(super) remote: remote::Remote,
    pub(super) root: String,
    pub(super) record: Record,
    pub(super) base: crate::jobs::Manifest,
    pub(super) upload: crate::jobs::Manifest,
}

/// Uploads `source`, runs `script` on the worker and waits for it to exit 0.
pub(super) async fn finish_on_worker(
    source: &Path,
    worker: Arc<dyn GrantedSend>,
    script: &str,
    outputs: &[&str],
) -> FinishedCommand {
    let record = remote_record(source, script, outputs);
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
    let argv = validate(&record.request).unwrap();
    let exec = remote
        .open(argv.clone(), Some(JobNeeds::default()), "test-command")
        .await
        .unwrap();
    let input = serde_json::json!({"argv":argv,"env":{},"job_id":record.job_id}).to_string() + "\n";
    let next = remote.write(&exec, 0, input.as_bytes()).await.unwrap();
    remote.close_stdin(&exec, next).await.unwrap();
    let mut cursor = 0;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let page = remote.read(&exec, cursor).await.unwrap();
            cursor = page.next_cursor;
            if let Some(outcome) = page.outcome {
                assert_eq!(outcome, crate::room_exec::ExecOutcome::Exited { code: 0 });
                break;
            }
        }
    })
    .await
    .unwrap();
    FinishedCommand {
        remote,
        root,
        record,
        base,
        upload,
    }
}

fn executable(path: &Path) -> bool {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o111 != 0
}

#[tokio::test]
async fn offload_job_return_applies_a_mode_only_change_and_checks_it_for_conflicts() {
    let source = crate::test_support::TestWorktree::new("offload-mode-source");
    let home = crate::test_support::TestWorktree::new("offload-mode-home");
    let scripts = source.path().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    for (name, mode, body) in [
        ("build.sh", 0o644, "#!/bin/sh\n"),
        ("run.sh", 0o755, "#!/bin/sh\n"),
        ("tool.sh", 0o644, "a"),
    ] {
        std::fs::write(scripts.join(name), body).unwrap();
        std::fs::set_permissions(scripts.join(name), std::fs::Permissions::from_mode(mode))
            .unwrap();
    }
    let finished = finish_on_worker(
        source.path(),
        worker_kernel(home.path()),
        "chmod +x scripts/build.sh; chmod -x scripts/run.sh; printf b > scripts/tool.sh",
        &[],
    )
    .await;
    // Another local edit of the same file's permissions while the job ran.
    std::fs::set_permissions(
        scripts.join("tool.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let (mut files, conflicts) = finished
        .remote
        .return_files(
            &finished.root,
            &finished.record,
            &finished.base,
            &finished.upload,
        )
        .await
        .unwrap();
    files.sort();
    assert_eq!(files, ["scripts/build.sh", "scripts/run.sh"]);
    assert_eq!(conflicts, ["scripts/tool.sh"]);
    assert!(
        executable(&scripts.join("build.sh")),
        "chmod +x on the worker must reach the home copy"
    );
    assert!(
        !executable(&scripts.join("run.sh")),
        "a removed executable bit must reach the home copy"
    );
    assert_eq!(std::fs::read(scripts.join("tool.sh")).unwrap(), b"a");
    assert!(executable(&scripts.join("tool.sh")));
    assert_eq!(
        std::fs::read(
            source
                .path()
                .join(".chariox/jobs/job-return-test/conflicts/scripts/tool.sh")
        )
        .unwrap(),
        b"b"
    );
}

#[tokio::test]
async fn offload_job_return_brings_back_files_below_nested_ignored_folders_of_a_recursive_output() {
    let source = crate::test_support::TestWorktree::new("offload-nested-source");
    let home = crate::test_support::TestWorktree::new("offload-nested-home");
    let finished = finish_on_worker(
        source.path(),
        worker_kernel(home.path()),
        "mkdir -p target/release/deps; printf app > target/release/app; printf lib > target/release/deps/lib.rlib",
        &["target/**"],
    )
    .await;
    let (mut files, conflicts) = finished
        .remote
        .return_files(
            &finished.root,
            &finished.record,
            &finished.base,
            &finished.upload,
        )
        .await
        .unwrap();
    files.sort();
    assert_eq!(
        files,
        ["target/release/app", "target/release/deps/lib.rlib"]
    );
    assert!(conflicts.is_empty());
    assert_eq!(
        std::fs::read(source.path().join("target/release/app")).unwrap(),
        b"app"
    );
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn offload_job_return_keeps_the_home_copys_read_and_write_bits() {
    let source = crate::test_support::TestWorktree::new("offload-bits-source");
    let home = crate::test_support::TestWorktree::new("offload-bits-home");
    let scripts = source.path().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    for (name, home_mode, body) in [
        ("note.txt", 0o644, "n"),
        ("build.sh", 0o644, "#!/bin/sh\n"),
        ("shared.sh", 0o664, "#!/bin/sh\n"),
        ("run.sh", 0o755, "#!/bin/sh\n"),
        ("both.sh", 0o640, "a"),
    ] {
        std::fs::write(scripts.join(name), body).unwrap();
        std::fs::set_permissions(
            scripts.join(name),
            std::fs::Permissions::from_mode(home_mode),
        )
        .unwrap();
    }
    let finished = finish_on_worker(
        source.path(),
        worker_kernel(home.path()),
        "printf m > scripts/note.txt; chmod +x scripts/build.sh scripts/shared.sh; chmod -x scripts/run.sh; chmod +x scripts/both.sh; printf b > scripts/both.sh",
        &[],
    )
    .await;
    let (mut files, conflicts) = finished
        .remote
        .return_files(
            &finished.root,
            &finished.record,
            &finished.base,
            &finished.upload,
        )
        .await
        .unwrap();
    files.sort();
    assert_eq!(
        files,
        [
            "scripts/both.sh",
            "scripts/build.sh",
            "scripts/note.txt",
            "scripts/run.sh",
            "scripts/shared.sh"
        ]
    );
    assert!(conflicts.is_empty());
    assert_eq!(std::fs::read(scripts.join("note.txt")).unwrap(), b"m");
    for (name, expected) in [
        ("note.txt", 0o644),
        ("build.sh", 0o755),
        ("shared.sh", 0o775),
        ("run.sh", 0o644),
        ("both.sh", 0o750),
    ] {
        assert_eq!(mode(&scripts.join(name)), expected, "{name}");
    }
}

/// Snapshot of the kernel's job record and return plan read from disk just before `ExecOpenJob`
/// is sent to the worker, outside the agent sandbox.
pub(super) struct OpenSnapshot {
    pub(super) record: Option<String>,
    pub(super) plan_exists: bool,
}

/// Fails one artifact read as a relay outage would, until it is disarmed.
pub(super) struct Outage {
    worker: Arc<Worker>,
    path: &'static str,
    pub(super) cut: std::sync::atomic::AtomicBool,
    /// Every request fails, as when the relay or the worker is gone.
    pub(super) down: std::sync::atomic::AtomicBool,
    /// Opening the command fails, as when the worker refuses it.
    pub(super) open_down: std::sync::atomic::AtomicBool,
    /// Optional `(record_path, plan_path)` to read right before `ExecOpenJob` opens.
    pub(super) observe_open: std::sync::Mutex<Option<(PathBuf, PathBuf)>>,
    /// Snapshots recorded on each `ExecOpenJob` when `observe_open` is set.
    pub(super) observed_open: std::sync::Mutex<Vec<OpenSnapshot>>,
}
impl GrantedSend for Outage {
    fn send<'a>(
        &'a self,
        id: String,
        request: &'a LocalDaemonRequest,
    ) -> crate::room_exec::gateway_placement::SendFuture<'a> {
        if matches!(request, LocalDaemonRequest::RunCommand(room) if matches!(room.operation, crate::local::RunCommandOperation::ExecOpenJob { .. }))
        {
            let paths = self.observe_open.lock().expect("observe_open lock").clone();
            if let Some((record_path, plan_path)) = paths {
                let snapshot = OpenSnapshot {
                    record: std::fs::read_to_string(&record_path).ok(),
                    plan_exists: plan_path.is_file(),
                };
                self.observed_open
                    .lock()
                    .expect("observed_open lock")
                    .push(snapshot);
            }
            if self.open_down.load(std::sync::atomic::Ordering::SeqCst) {
                return Box::pin(async {
                    Err(crate::runtime::kernel_gateway::GatewayError::Remote {
                        name: "worker".into(),
                        code: "open_refused".into(),
                        message: "the worker refused the command".into(),
                        retryable: false,
                    })
                });
            }
        }
        if self.down.load(std::sync::atomic::Ordering::SeqCst)
            || (self.cut.load(std::sync::atomic::Ordering::SeqCst)
                && matches!(request, LocalDaemonRequest::ReadKernelFile(read) if read.path.ends_with(self.path)))
        {
            return Box::pin(async {
                Err(crate::runtime::kernel_gateway::GatewayError::Remote {
                    name: "worker".into(),
                    code: "relay_outage".into(),
                    message: "relay outage".into(),
                    retryable: false,
                })
            });
        }
        self.worker.send(id, request)
    }
}

pub(super) struct HeldWorker {
    pub(super) state: KernelRuntimeState,
    pub(super) run: crate::provider::RuntimeProviderRun,
    pub(super) task: AgentTaskExecution,
    pub(super) workspace: crate::test_support::TestWorktree,
    pub(super) _home: crate::test_support::TestWorktree,
    pub(super) outage: Arc<Outage>,
    pub(super) job_id: String,
}

/// A job record of a remote command whose worker is the test's own second kernel.
pub(super) struct Prepared {
    pub(super) state: KernelRuntimeState,
    pub(super) run: crate::provider::RuntimeProviderRun,
    pub(super) task: AgentTaskExecution,
    pub(super) workspace: crate::test_support::TestWorktree,
    pub(super) home: crate::test_support::TestWorktree,
    pub(super) outage: Arc<Outage>,
    pub(super) record: Record,
    pub(super) machine: super::super::job_compute::JobMachine,
}

pub(super) fn test_machine(grant: Arc<Outage>) -> super::super::job_compute::JobMachine {
    super::super::job_compute::JobMachine {
        machine_label: "offload-test".into(),
        address: None,
        kernel_id: "worker".into(),
        grant,
        class: Some(super::super::job_compute::JobClass {
            allocation_ref: "cleanup-test".into(),
            capability_revision: "v1".into(),
            class_id: "test-class".into(),
            rate_per_minute: crate::local::JobMachineRate {
                amount_micros: 1,
                currency: "usd".into(),
            },
        }),
    }
}

pub(super) async fn prepared(script: &str, outputs: &[&str]) -> Prepared {
    let (state, run, task, workspace) = super::tests::fixture().await;
    let home = crate::test_support::TestWorktree::new("offload-outage-home");
    let outage = Arc::new(Outage {
        worker: worker_kernel(home.path()),
        path: "target/second.bin",
        cut: true.into(),
        down: false.into(),
        open_down: false.into(),
        observe_open: std::sync::Mutex::new(None),
        observed_open: std::sync::Mutex::new(Vec::new()),
    });
    let started = state
        .dispatch_job_tool(
            Some(&run),
            "chariox.jobs.run",
            &serde_json::json!({"command":["/bin/echo","placeholder"],"wait_s":5}),
            &task,
        )
        .await
        .unwrap();
    let driver = state.job_wake_driver.as_ref().unwrap();
    let mut record = driver.read(started["job_id"].as_str().unwrap()).unwrap();
    record.request = remote_record(workspace.path(), script, outputs).request;
    record.placement = JobPlacement::Remote;
    record.state = "uploading".into();
    record.result = None;
    record.allocation_ref = Some("cleanup-test".into());
    record.capability_revision = Some("v1".into());
    record.deleted = false;
    let machine = test_machine(outage.clone());
    Prepared {
        state,
        run,
        task,
        workspace,
        home,
        outage,
        record,
        machine,
    }
}

impl Prepared {
    /// Runs the command and settles its job the way the driver does.
    pub(super) async fn run(&mut self) -> Result<JobResult, DaemonError> {
        let mut output = super::execute::Output::new(&self.state, &self.record).unwrap();
        let (_cancel, mut cancelled) = watch::channel(false);
        let result = self
            .state
            .run_remote_job(
                &mut self.record,
                &self.machine,
                &BTreeMap::new(),
                &mut output,
                &mut cancelled,
            )
            .await;
        self.state
            .complete_remote_job(&mut self.record, &mut output, result, false)
            .await
    }
}

/// A command that made two artifacts finished on the worker while the read of the second failed.
pub(super) async fn worker_held_after_failed_return() -> HeldWorker {
    let mut job = prepared(
        "mkdir -p target; printf one > target/first.bin; printf two > target/second.bin",
        &["target/*.bin"],
    )
    .await;
    // The worker is told its job started; any later request is the release.
    let release = super::cleanup_tests::service(
        &job.state,
        vec![
            ("job_started", 200, super::cleanup_tests::machine("ready")),
            ("get", 200, super::cleanup_tests::machine("deleted")),
        ],
    )
    .await;
    job.run().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !release.is_finished(),
        "the worker was released while a file it produced had not come home"
    );
    release.abort();
    job.record.state = "finished".into();
    let driver = job.state.job_wake_driver.as_ref().unwrap();
    driver.save(&job.record).unwrap();
    let saved = driver.read(&job.record.job_id).unwrap();
    assert!(saved.remote.holds_worker() && !saved.deleted);
    assert!(saved
        .result
        .unwrap()
        .output_tail
        .contains("files could not all be returned"));
    assert_eq!(
        std::fs::read(job.workspace.path().join("target/first.bin")).unwrap(),
        b"one"
    );
    assert!(!job.workspace.path().join("target/second.bin").exists());
    HeldWorker {
        state: job.state,
        run: job.run,
        task: job.task,
        workspace: job.workspace,
        _home: job.home,
        outage: job.outage,
        job_id: job.record.job_id,
    }
}

pub(super) async fn release_service(state: &KernelRuntimeState) -> tokio::task::JoinHandle<()> {
    super::cleanup_tests::service(
        state,
        vec![("get", 200, super::cleanup_tests::machine("deleted"))],
    )
    .await
}

impl HeldWorker {
    pub(super) async fn job_tool(&self, name: &str) -> serde_json::Value {
        tokio::time::timeout(
            super::cleanup_tests::SCRIPTED_REQUEST_DEADLINE,
            self.state.dispatch_job_tool(
                Some(&self.run),
                name,
                &serde_json::json!({"job_id":self.job_id}),
                &self.task,
            ),
        )
        .await
        .unwrap_or_else(|_| panic!("{name} never answered"))
        .unwrap()
    }
}

#[tokio::test]
async fn offload_job_keeps_the_worker_until_files_that_could_not_be_returned_are_collected() {
    let held = worker_held_after_failed_return().await;
    held.outage
        .cut
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let release = release_service(&held.state).await;
    let status = held.job_tool("chariox.jobs.status").await;
    release.await.unwrap();
    assert_eq!(
        std::fs::read(held.workspace.path().join("target/second.bin")).unwrap(),
        b"two"
    );
    assert_eq!(status["deleted"], true);
    assert_eq!(status["return_pending"], false);
    assert_eq!(status["result"]["exit_code"], 0);
    assert_eq!(status["result"]["outcome"], "completed");
    assert_eq!(
        status["result"]["files_back"],
        serde_json::json!(["target/first.bin", "target/second.bin"])
    );
}

#[tokio::test]
async fn offload_job_status_keeps_the_worker_while_its_files_still_cannot_be_returned() {
    let held = worker_held_after_failed_return().await;
    let status = held.job_tool("chariox.jobs.status").await;
    assert_eq!(status["deleted"], false);
    assert_eq!(status["return_pending"], true);
    assert!(status["return_error"]
        .as_str()
        .unwrap()
        .contains("relay outage"));
    assert!(!held.workspace.path().join("target/second.bin").exists());
}

#[tokio::test]
async fn offload_job_cancel_gives_up_the_files_and_deletes_the_worker() {
    let held = worker_held_after_failed_return().await;
    let release = release_service(&held.state).await;
    let status = held.job_tool("chariox.jobs.cancel").await;
    release.await.unwrap();
    assert_eq!(status["deleted"], true);
    assert_eq!(status["return_pending"], false);
    assert!(!held.workspace.path().join("target/second.bin").exists());
}

pub(super) fn job_state_path(state: &KernelRuntimeState, relative: &str) -> PathBuf {
    state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs")
        .join(relative)
}

#[tokio::test]
async fn offload_job_has_its_return_plan_and_worker_hold_saved_before_the_command_runs() {
    let mut job = prepared("true", &[]).await;
    let id = job.record.job_id.clone();
    let record = job_state_path(&job.state, &format!("{id}.json"));
    let plan = job_state_path(&job.state, &format!("{id}/return.json"));
    *job.outage.observe_open.lock().expect("observe_open lock") = Some((record, plan));
    job.outage
        .cut
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let release = super::cleanup_tests::service(
        &job.state,
        vec![
            ("job_started", 200, super::cleanup_tests::machine("ready")),
            ("get", 200, super::cleanup_tests::machine("deleted")),
        ],
    )
    .await;
    job.run().await.unwrap();
    release.await.unwrap();
    let observed = job.outage.observed_open.lock().expect("observed_open lock");
    assert_eq!(
        observed.len(),
        1,
        "expected ExecOpenJob to be sent once before the command runs"
    );
    let snapshot = &observed[0];
    assert!(
        snapshot.plan_exists,
        "return.json was not saved before ExecOpenJob opened"
    );
    let record_text = snapshot
        .record
        .as_deref()
        .expect("job record json must exist before ExecOpenJob opens");
    let parsed: serde_json::Value =
        serde_json::from_str(record_text).expect("job record json must be valid JSON");
    let remote = &parsed["remote"];
    assert!(
        *remote == serde_json::json!("Planned") || remote.get("Running").is_some(),
        "expected saved remote state to be Planned or Running before ExecOpenJob opened, got {remote}"
    );
}

#[tokio::test]
async fn offload_job_does_not_run_its_command_when_its_return_plan_cannot_be_kept() {
    let probe = crate::test_support::TestWorktree::new("offload-plan-refused");
    let marker = probe.path().join("marker");
    let mut job = prepared("true", &[]).await;
    job.record.request.command = JobCommand::Argv(vec![
        "/bin/sh".into(),
        "-c".into(),
        format!("printf ran > {marker:?}"),
    ]);
    // A directory where the plan file goes: its write cannot succeed.
    std::fs::create_dir_all(job_state_path(
        &job.state,
        &format!("{}/return.json/occupied", job.record.job_id),
    ))
    .unwrap();
    let release = super::cleanup_tests::service(
        &job.state,
        vec![("get", 200, super::cleanup_tests::machine("deleted"))],
    )
    .await;
    let result = job.run().await.unwrap();
    release.await.unwrap();
    assert!(
        !marker.exists(),
        "the command ran although its outputs could not be tracked"
    );
    assert!(result.output_tail.contains("return plan"));
    assert!(job.record.deleted && !job.record.remote.holds_worker());
}

#[tokio::test]
async fn offload_job_after_a_restart_reconciles_the_kept_worker_with_the_service_before_collecting()
{
    let held = worker_held_after_failed_return().await;
    // A restarted kernel has no live grant and its gateway does not know the private worker.
    held.state
        .job_wake_driver
        .as_ref()
        .unwrap()
        .return_grants
        .lock()
        .unwrap()
        .remove(&held.job_id);
    // The service names the allocation but has no reachable target for it.
    let service = super::cleanup_tests::service(
        &held.state,
        vec![("get", 200, super::cleanup_tests::machine("ready"))],
    )
    .await;
    let status = held.job_tool("chariox.jobs.status").await;
    tokio::time::timeout(Duration::from_secs(5), service)
        .await
        .expect("the saved allocation was never reconciled through the control plane")
        .unwrap();
    assert_eq!(status["return_pending"], true);
    assert_eq!(status["deleted"], false);
    assert!(status["return_error"]
        .as_str()
        .unwrap()
        .contains("no reachable"));
}

/// A home kernel that died while the command still ran on its worker: the record is what the
/// last save left, the worker kept running, and the grant of the dead process is gone with it.
pub(super) struct Crashed {
    pub(super) held: HeldWorker,
    pub(super) service: tokio::task::JoinHandle<()>,
}

pub(super) async fn crashed_while_running(
    script: &str,
    responses: Vec<(&'static str, u16, serde_json::Value)>,
) -> Crashed {
    let job = prepared(script, &["target/*.bin"]).await;
    job.outage
        .cut
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let driver = job.state.job_wake_driver.as_ref().unwrap();
    driver.save(&job.record).unwrap();
    let service = super::cleanup_tests::service(&job.state, responses).await;
    let home = {
        let state = job.state.clone();
        let mut record = driver.read(&job.record.job_id).unwrap();
        let machine = test_machine(job.outage.clone());
        tokio::spawn(async move {
            let mut output = super::execute::Output::new(&state, &record).unwrap();
            let (_cancel, mut cancelled) = watch::channel(false);
            let _ = state
                .run_remote_job(
                    &mut record,
                    &machine,
                    &BTreeMap::new(),
                    &mut output,
                    &mut cancelled,
                )
                .await;
        })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while driver.read(&job.record.job_id).unwrap().state != "running" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command never started");
    home.abort();
    let _ = home.await;
    Crashed {
        held: HeldWorker {
            state: job.state,
            run: job.run,
            task: job.task,
            workspace: job.workspace,
            _home: job.home,
            outage: job.outage,
            job_id: job.record.job_id,
        },
        service,
    }
}

impl Crashed {
    /// The restarted kernel recovers the job's wake the way startup does.
    pub(super) fn restart(&self) {
        recover_job(&self.held.state, &self.held.job_id);
    }

    pub(super) async fn finished(&self) -> serde_json::Value {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let status = self.held.job_tool("chariox.jobs.status").await;
                if status["state"] == "finished" {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the job never finished")
    }
}

/// The restarted kernel recovers the job's wake the way startup does.
pub(super) fn recover_job(state: &KernelRuntimeState, job_id: &str) {
    let driver = state.job_wake_driver.as_ref().unwrap();
    let wake_id = driver.read(job_id).unwrap().wake_id;
    let wake = state
        .owned
        .durable_state_store
        .agent_wake(&wake_id)
        .unwrap()
        .unwrap();
    assert!(matches!(driver.recover(&wake), Recovery::Reattached));
}

pub(super) const TWO_ARTIFACTS: &str =
    "mkdir -p target; printf one > target/first.bin; sleep 3; printf two > target/second.bin";

#[tokio::test]
async fn offload_job_after_a_restart_waits_for_its_running_command_before_collecting_or_releasing()
{
    let crashed = crashed_while_running(
        TWO_ARTIFACTS,
        vec![
            ("job_started", 200, super::cleanup_tests::machine("ready")),
            ("get", 200, super::cleanup_tests::machine("deleted")),
        ],
    )
    .await;
    crashed.restart();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let early = crashed.held.job_tool("chariox.jobs.status").await;
    assert_ne!(early["state"], "finished");
    assert_eq!(early["deleted"], false);
    assert!(
        !crashed
            .held
            .workspace
            .path()
            .join("target/first.bin")
            .exists(),
        "a file was accepted while its command still ran"
    );
    assert!(
        !crashed.service.is_finished(),
        "the worker was released while its command still ran"
    );
    let status = crashed.finished().await;
    crashed.service.await.unwrap();
    assert_eq!(status["deleted"], true);
    assert_eq!(
        status["result"]["outcome"], "completed",
        "{}",
        status["result"]["output_tail"]
    );
    assert_eq!(
        status["result"]["files_back"],
        serde_json::json!(["target/first.bin", "target/second.bin"])
    );
    for (name, body) in [("first", "one"), ("second", "two")] {
        assert_eq!(
            std::fs::read(
                crashed
                    .held
                    .workspace
                    .path()
                    .join(format!("target/{name}.bin"))
            )
            .unwrap(),
            body.as_bytes()
        );
    }
}

#[tokio::test]
async fn row511_repeat_job_transfers_only_changed_files_and_isolates_cache_from_mutations() {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    struct CountingWorker {
        inner: Arc<Worker>,
        write_calls: AtomicUsize,
        write_bytes: AtomicU64,
    }
    impl CountingWorker {
        fn reset(&self) {
            self.write_calls.store(0, Ordering::SeqCst);
            self.write_bytes.store(0, Ordering::SeqCst);
        }
    }
    impl GrantedSend for CountingWorker {
        fn send<'a>(
            &'a self,
            id: String,
            request: &'a crate::local::LocalDaemonRequest,
        ) -> crate::room_exec::gateway_placement::SendFuture<'a> {
            if let crate::local::LocalDaemonRequest::WriteKernelFile(write) = request {
                self.write_calls.fetch_add(1, Ordering::SeqCst);
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(&write.data_base64)
                    .map(|b| b.len() as u64)
                    .unwrap_or(0);
                self.write_bytes.fetch_add(decoded, Ordering::SeqCst);
            }
            self.inner.send(id, request)
        }
    }

    let source = crate::test_support::TestTempDir::new("row511-src");
    let worker_home = crate::test_support::TestTempDir::new("row511-worker-home");
    let worker = Arc::new(CountingWorker {
        inner: worker_kernel(worker_home.path()),
        write_calls: AtomicUsize::new(0),
        write_bytes: AtomicU64::new(0),
    });

    // Seed a ~2 MiB workspace with nested dirs, spaces in filenames, and an executable script.
    std::fs::create_dir_all(source.join("assets/nested")).unwrap();
    let big_blob = vec![b'A'; 2 * 1024 * 1024];
    std::fs::write(source.join("assets/big.bin"), &big_blob).unwrap();
    std::fs::write(source.join("assets/nested/my data.txt"), b"original-nested").unwrap();
    std::fs::write(source.join("edit-me.txt"), b"v1").unwrap();
    std::fs::write(source.join("drop-me.txt"), b"temporary").unwrap();
    let script_path = source.join("run.sh");
    std::fs::write(&script_path, "#!/bin/sh\necho script-ran\n").unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Job 1: cold cache -> uploads full ~2 MiB workspace and populates target .cache.
    let run_job = |job_id: &str, script: &str| {
        let mut rec = remote_record(source.path(), script, &[]);
        rec.job_id = job_id.into();
        rec
    };
    let rec1 = run_job(
        "job-row511-one",
        "./run.sh && test -f 'assets/nested/my data.txt'",
    );
    let ws1 = rec1.transfer_workspace().unwrap();
    let up1 = ws1.snapshot(&[]).unwrap();
    let (_tx, cancelled) = watch::channel(false);
    let loc1 = remote::Remote::locate(worker.clone(), &rec1.job_id)
        .await
        .unwrap();
    let rem1 = remote::Remote::prepare(worker.clone(), &rec1, &loc1, &up1, &cancelled)
        .await
        .unwrap();
    let job1_bytes = worker.write_bytes.load(Ordering::SeqCst);
    assert!(
        job1_bytes >= 2 * 1024 * 1024,
        "first cold run should upload the full ~2 MiB workspace, got {job1_bytes}"
    );
    rem1.remove_workspace(&loc1.root).await.unwrap();
    assert!(!worker_home.join("chariox-jobs/job-row511-one").exists());

    // Job 2: edit 1 small file (<100 B), verify delta upload is < 1 KiB (<< 1 MiB) and < 10 s,
    // verify executable bit preserved on cached script, and mutate a cached file in place.
    std::fs::write(source.join("edit-me.txt"), b"v2-changed-only-this-file").unwrap();
    worker.reset();
    let started = std::time::Instant::now();
    let rec2 = run_job(
        "job-row511-two",
        "set -e; [ \"$(./run.sh)\" = \"script-ran\" ]; [ \"$(cat edit-me.txt)\" = \"v2-changed-only-this-file\" ]; [ \"$(cat 'assets/nested/my data.txt')\" = \"original-nested\" ]; [ \"$(wc -c < assets/big.bin | tr -d ' ')\" = \"2097152\" ]; printf mutated > 'assets/nested/my data.txt'",
    );
    let ws2 = rec2.transfer_workspace().unwrap();
    let up2 = ws2.snapshot(&[]).unwrap();
    let loc2 = remote::Remote::locate(worker.clone(), &rec2.job_id)
        .await
        .unwrap();
    let rem2 = remote::Remote::prepare(worker.clone(), &rec2, &loc2, &up2, &cancelled)
        .await
        .unwrap();
    let prep_elapsed = started.elapsed();
    let job2_bytes = worker.write_bytes.load(Ordering::SeqCst);
    let job2_calls = worker.write_calls.load(Ordering::SeqCst);
    assert!(
        job2_bytes < 1024,
        "delta job should upload only the changed 25-byte file (< 1 KiB), got {job2_bytes} bytes in {job2_calls} writes"
    );
    assert_eq!(
        job2_calls, 1,
        "only 1 WriteKernelFile for the 1 changed file"
    );
    assert!(
        prep_elapsed < Duration::from_secs(10),
        "delta job preparation took {prep_elapsed:?} (> 10s)"
    );
    // Execute Job 2's command (which verifies cached script + files and mutates a cached copy).
    let argv2 = validate(&rec2.request).unwrap();
    let exec2 = rem2
        .open(argv2.clone(), Some(JobNeeds::default()), "cmd-2")
        .await
        .unwrap();
    let input2 = serde_json::json!({"argv":argv2,"env":{},"job_id":rec2.job_id}).to_string() + "\n";
    let next2 = rem2.write(&exec2, 0, input2.as_bytes()).await.unwrap();
    rem2.close_stdin(&exec2, next2).await.unwrap();
    let mut cursor2 = 0;
    loop {
        let page = rem2.read(&exec2, cursor2).await.unwrap();
        cursor2 = page.next_cursor;
        if let Some(outcome) = page.outcome {
            assert_eq!(outcome, crate::room_exec::ExecOutcome::Exited { code: 0 });
            break;
        }
    }
    rem2.remove_workspace(&loc2.root).await.unwrap();

    // Job 3: delete drop-me.txt locally and run again with zero uploads -> verify:
    // (a) 0 WriteKernelFile bytes, (b) drop-me.txt is absent, (c) my data.txt still has unmodified
    // "original-nested" (cache was never corrupted by Job 2's in-place mutation).
    std::fs::remove_file(source.join("drop-me.txt")).unwrap();
    worker.reset();
    let rec3 = run_job(
        "job-row511-three",
        "set -e; [ ! -e drop-me.txt ]; [ \"$(cat 'assets/nested/my data.txt')\" = \"original-nested\" ]",
    );
    let ws3 = rec3.transfer_workspace().unwrap();
    let up3 = ws3.snapshot(&[]).unwrap();
    let loc3 = remote::Remote::locate(worker.clone(), &rec3.job_id)
        .await
        .unwrap();
    let rem3 = remote::Remote::prepare(worker.clone(), &rec3, &loc3, &up3, &cancelled)
        .await
        .unwrap();
    assert_eq!(worker.write_bytes.load(Ordering::SeqCst), 0);
    assert_eq!(worker.write_calls.load(Ordering::SeqCst), 0);
    let argv3 = validate(&rec3.request).unwrap();
    let exec3 = rem3
        .open(argv3.clone(), Some(JobNeeds::default()), "cmd-3")
        .await
        .unwrap();
    let input3 = serde_json::json!({"argv":argv3,"env":{},"job_id":rec3.job_id}).to_string() + "\n";
    let next3 = rem3.write(&exec3, 0, input3.as_bytes()).await.unwrap();
    rem3.close_stdin(&exec3, next3).await.unwrap();
    let mut cursor3 = 0;
    loop {
        let page = rem3.read(&exec3, cursor3).await.unwrap();
        cursor3 = page.next_cursor;
        if let Some(outcome) = page.outcome {
            assert_eq!(outcome, crate::room_exec::ExecOutcome::Exited { code: 0 });
            break;
        }
    }
    rem3.remove_workspace(&loc3.root).await.unwrap();
    assert!(!worker_home.join("chariox-jobs/job-row511-three").exists());
}

#[tokio::test]
async fn row511_utility_with_io_handles_exec_input_busy_backpressure_on_large_manifest() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct BusyTrackingWorker {
        inner: Arc<Worker>,
        busy_count: AtomicUsize,
        failed_receipts: std::sync::Mutex<
            std::collections::HashMap<String, crate::runtime::kernel_gateway::GatewayError>,
        >,
    }
    impl GrantedSend for BusyTrackingWorker {
        fn send<'a>(
            &'a self,
            id: String,
            request: &'a crate::local::LocalDaemonRequest,
        ) -> crate::room_exec::gateway_placement::SendFuture<'a> {
            Box::pin(async move {
                if let Some(cached) = self.failed_receipts.lock().unwrap().get(&id).cloned() {
                    return Err(cached);
                }
                let result = self.inner.send(id.clone(), request).await;
                if let Err(ref error) = result {
                    if error.code() == "exec_input_busy" {
                        self.busy_count.fetch_add(1, Ordering::SeqCst);
                    }
                    self.failed_receipts
                        .lock()
                        .unwrap()
                        .insert(id, error.clone());
                }
                result
            })
        }
    }

    let worker_home = crate::test_support::TestTempDir::new("row511-busy-home");
    let worker = Arc::new(BusyTrackingWorker {
        inner: worker_kernel(worker_home.path()),
        busy_count: AtomicUsize::new(0),
        failed_receipts: std::sync::Mutex::new(std::collections::HashMap::new()),
    });
    let room = crate::room_exec::gateway_placement::create_target_room(
        &*worker,
        "row511-busy-room",
        Some(&worker_home.path().to_string_lossy()),
    )
    .await
    .unwrap();
    let remote = remote::Remote::new(worker.clone(), room, "job-row511-busy".into());

    // Build a > 450 KiB manifest (~15 x 32 KiB chunks), exceeding both the OS pipe buffer
    // (~64 KiB) and RoomExec's 8-message input queue (256 KiB).
    let line_count = 4500usize;
    let mut manifest = String::with_capacity(line_count * 105);
    let sha = "a".repeat(64);
    for i in 0..line_count {
        manifest.push_str(&format!(
            "{i} {sha} 0 packages/module-{:02}/nested/source-file-{:04}.txt\n",
            i % 50,
            i
        ));
    }
    assert!(
        manifest.len() > 12 * 32 * 1024,
        "manifest must exceed 12 chunks to fill the pipe and 8-slot exec queue"
    );

    let (_tx, cancelled) = watch::channel(false);
    // Delay before consuming stdin so the pipe and 8-slot exec queue fill up and emit
    // exec_input_busy, then drain all input and emit the exact line count on stdout.
    let stdout = remote
        .utility_with_io(
            vec![
                "/bin/sh".into(),
                "-c".into(),
                "sleep 0.5; wc -l | tr -d ' '".into(),
            ],
            manifest.as_bytes(),
            "busy-manifest",
            &cancelled,
        )
        .await
        .expect("utility_with_io must recover from exec_input_busy backpressure");
    assert_eq!(String::from_utf8_lossy(&stdout).trim(), "4500");
    assert!(
        worker.busy_count.load(Ordering::SeqCst) > 0,
        "expected at least one exec_input_busy backpressure response during slow-consumer streaming"
    );
}
