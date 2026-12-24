use super::*;
use std::sync::Arc;
use std::collections::BTreeMap;
use std::sync::Mutex;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};

#[test]
fn abort_actor_preserves_a_tool_result_already_queued_by_the_real_reader() {
    let worktree = crate::test_support::TestWorktree::new("abort-reader-result");
    let gate = worktree.path().join("release-result");
    let run = RuntimeProviderRun::new(
        "abort-reader-result",
        &LaunchProviderRequest::new("room", "claude", "claude", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "reader-fixture".into(),
            pty_target: None,
            pty_program: Some("/bin/sh".into()),
            pty_args: vec!["-c".into(), r#"
read -r initial
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"before-stop","name":"mcp__chariox__run_command","input":{"command":"printf done"}}]}}'
while [ ! -e "$RESULT_GATE" ]; do sleep 0.01; done
printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"before-stop","content":"done"}]}}'
while IFS= read -r line; do :; done
"#.into()],
            pty_env: BTreeMap::from([("RESULT_GATE".into(), gate.display().to_string())]),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    assert!(run.client_interface().is_chariox());
    let binding = crate::provider::initialize_claude_runtime(&run).unwrap();
    let mailbox = crate::provider::ProviderRunActorMailbox::default();
    mailbox.insert_claude_runtime(run.id().into(), binding.state);
    struct Cleanup(crate::provider::ProviderRunActorMailbox, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            self.0.clear_runtime(&self.1);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !self.0.claude_owned_processes(&self.1).is_empty() {
                assert!(
                    std::time::Instant::now() < until,
                    "the reader fixture must physically finish"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    let _cleanup = Cleanup(mailbox.clone(), run.id().into());
    let mut acceptance = mailbox
        .spawn_submit(
            "room".into(),
            run.id().into(),
            "agent".into(),
            "kernel-prompt".into(),
            run.clone(),
            crate::prompt_assembly::PromptEnvelope::new(
                "begin",
                "",
                vec![],
                crate::prompt_assembly::PromptManifest::current(),
            ),
        )
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(done) = mailbox.drain_finished_submits().pop() {
            done.result.unwrap();
            break;
        }
        assert!(std::time::Instant::now() < until, "submit must finish");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    loop {
        match acceptance.try_recv() {
            Ok(receipt) => {
                assert_eq!(
                    receipt,
                    crate::provider::ProviderPromptSubmitReceipt::Accepted
                );
                break;
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                assert!(
                    std::time::Instant::now() < until,
                    "submit acceptance must finish"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => panic!("submit receipt closed: {error}"),
        }
    }
    let mut poll_in_progress = false;
    loop {
        if !poll_in_progress {
            poll_in_progress = mailbox
                .spawn_output_poll(run.id().into(), run.clone())
                .unwrap();
        }
        let finished = mailbox.drain_finished_output_polls();
        if !finished.is_empty() {
            poll_in_progress = false;
            if finished.into_iter().any(|job| {
                job.result.unwrap().is_some_and(|batch| {
                    batch
                        .chunks
                        .iter()
                        .any(|chunk| chunk.merge_key.as_deref() == Some("before-stop"))
                })
            }) {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < until,
            "the normal actor must observe the invocation first"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    mailbox.output_ready_signal.take_ready_provider_run_ids();
    let before_result = mailbox.output_ready_signal.sequence();
    std::fs::write(&gate, b"ready").unwrap();
    while mailbox.output_ready_signal.sequence() == before_result {
        assert!(
            std::time::Instant::now() < until,
            "the real reader must queue the result before abort"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let owned_process = mailbox.claude_owned_process(run.id()).unwrap();
    owned_process.capture_prompt_abort().unwrap();
    owned_process.set_prompt_abort_context(Some("kernel-prompt"));
    mailbox.close_prompt_abort_output_admission(run.id());
    // This steer was admitted while the original turn still ran. Executing
    // its real write after capture must not erase the cancelled reader's owner.
    let mut steering = crate::prompt_assembly::PromptEnvelope::new(
        "finish the accepted work",
        "",
        vec![],
        crate::prompt_assembly::PromptManifest::current(),
    );
    steering.steering = true;
    let mut steering_receipt = mailbox
        .spawn_submit(
            "room".into(),
            run.id().into(),
            "agent".into(),
            "steer-before-stop".into(),
            run.clone(),
            steering,
        )
        .unwrap();
    loop {
        if let Some(done) = mailbox.drain_finished_submits().pop() {
            done.result.unwrap();
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "the admitted steer must finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    loop {
        match steering_receipt.try_recv() {
            Ok(receipt) => {
                assert_eq!(
                    receipt,
                    crate::provider::ProviderPromptSubmitReceipt::Accepted
                );
                break;
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                assert!(
                    std::time::Instant::now() < until,
                    "the steer receipt must finish"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => panic!("steer receipt closed: {error}"),
        }
    }
    assert_eq!(
        owned_process.prompt_abort_context().as_deref(),
        Some("kernel-prompt"),
        "an admitted steer erased the cancelled old reader's prompt owner"
    );
    assert!(
        !mailbox
            .spawn_output_poll(run.id().into(), run.clone())
            .unwrap(),
        "steering must not reopen cancelled output admission"
    );
    mailbox
        .spawn_abort(
            "room".into(),
            run.id().into(),
            "kernel-prompt".into(),
            run.clone(),
        )
        .unwrap();
    loop {
        if let Some(done) = mailbox.drain_finished_aborts().pop() {
            done.result.unwrap();
            break;
        }
        assert!(std::time::Instant::now() < until, "abort must finish");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (slot, mut state) = mailbox
        .runtime_registry
        .take_claude_runtime(run.id())
        .unwrap();
    let batch = crate::provider::claude_runtime::drain_claude_events(&run, &mut state).unwrap();
    mailbox
        .runtime_registry
        .restore_claude_runtime_if_live(run.id(), &slot, state);
    assert!(
        batch.chunks.iter().any(|chunk| {
            let value: serde_json::Value = serde_json::from_slice(&chunk.bytes).unwrap();
            value["id"] == "before-stop" && value["status"] == "completed"
        }),
        "abort discarded a completion already queued by its old reader"
    );
}

#[test]
fn claude_process_identity_registry_recovers_poisoned_map_and_slot() {
    let registry = ProviderRunRuntimeRegistry::default();
    let identity = crate::runtime::kernel_access::process::inspect(std::process::id())
        .unwrap()
        .0;
    let slot = Arc::new(Mutex::new(Some(identity.clone())));
    registry
        .claude_processes
        .lock()
        .unwrap()
        .insert("fixture".into(), slot.clone());
    let map = registry.claude_processes.clone();
    assert!(std::thread::spawn(move || {
        let _guard = map.lock().unwrap();
        panic!("fixture map poison");
    })
    .join()
    .is_err());
    assert!(std::thread::spawn(move || {
        let _guard = slot.lock().unwrap();
        panic!("fixture slot poison");
    })
    .join()
    .is_err());
    assert_eq!(
        registry.claude_process_identities(),
        vec![("fixture".into(), identity)]
    );
    registry.clear_runtime_state("fixture", false);
    assert!(registry.claude_process_identities().is_empty());
}

#[test]
fn finishing_old_claude_retirement_preserves_the_replacement_generation() {
    let run = RuntimeProviderRun::new(
        "retirement-generation",
        &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "fixture-pipe".into(),
            pty_target: None,
            pty_program: Some("/bin/sh".into()),
            pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let registry = ProviderRunRuntimeRegistry::default();
    let old = crate::provider::initialize_claude_runtime(&run).unwrap();
    let process = old.state.owned_process();
    struct Release(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::Release);
        }
    }
    let release = Release(process.defer_cleanup_for_test());
    registry.insert_claude_runtime(run.id().into(), old.state);
    let (old_slot, old_state) = registry.take_claude_runtime(run.id()).unwrap();
    assert!(
        old_slot.lock().unwrap().is_none(),
        "the real old generation receiver is leased"
    );
    registry.clear_runtime(run.id(), false);
    let retired_record = registry
        .retiring_claude_runs
        .lock()
        .unwrap()
        .get(run.id())
        .unwrap()[0]
        .clone();
    let fresh = crate::provider::initialize_claude_runtime(&run).unwrap();
    let fresh_identity = fresh
        .state
        .process_identity_slot()
        .lock()
        .unwrap()
        .clone()
        .unwrap();
    registry.insert_claude_runtime(run.id().into(), fresh.state);
    assert_eq!(registry.claude_owned_processes(run.id()).len(), 2);
    drop(release);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while retired_record
        .lease_outcome
        .load(std::sync::atomic::Ordering::Acquire)
        == 0
    {
        assert!(
            std::time::Instant::now() < until,
            "the real retired worker must report its leased-slot attempt"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        retired_record
            .lease_outcome
            .load(std::sync::atomic::Ordering::Acquire),
        1,
        "a context-None retirement must retain its leased receiver for the exact generation"
    );
    assert!(process.prompt_abort_context().is_none());
    assert_eq!(registry.claude_owned_processes(run.id()).len(), 2);
    registry.restore_claude_runtime_if_live(run.id(), &old_slot, old_state);
    assert_eq!(
        registry.claude_process_identities(),
        vec![(run.id().to_string(), fresh_identity.clone())],
        "returning the old lease must never replace the same-run successor"
    );
    while registry.claude_owned_processes(run.id()).len() != 1 {
        assert!(
            std::time::Instant::now() < until,
            "old generation cleanup must finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        registry.claude_process_identities(),
        vec![(run.id().to_string(), fresh_identity)]
    );
    assert!(registry.state_bound(run.id()));
    registry.clear_runtime(run.id(), false);
}

#[test]
fn claude_launch_identity_survives_actor_lease_and_clear_blocks_late_restore() {
    let run = RuntimeProviderRun::new(
        "piped-process-identity",
        &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "fixture-pipe".into(),
            pty_target: None,
            pty_program: Some("/bin/sh".into()),
            pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let binding = crate::provider::initialize_claude_runtime(&run).unwrap();
    let registry = ProviderRunRuntimeRegistry::default();
    registry.insert_claude_runtime(run.id().into(), binding.state);
    let before = registry.claude_process_identities();
    assert_eq!(before.len(), 1);
    let (slot, state) = registry.take_claude_runtime(run.id()).unwrap();
    assert_eq!(registry.claude_process_identities(), before);
    // Restart updates the shared identity even while the actor owns state.
    state
        .process_identity_slot()
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .start += 1;
    assert_ne!(registry.claude_process_identities(), before);
    registry.clear_runtime(run.id(), false);
    assert!(registry.claude_process_identities().is_empty());
    registry.restore_claude_runtime_if_live(run.id(), &slot, state);
    assert!(registry.claude_process_identities().is_empty());
}
#[test]
fn claude_lease_return_during_retirement_handoff_preserves_both_contexts() {
    for captured in [false, true] {
        let run = RuntimeProviderRun::new(
            "retirement-handoff",
            &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "fixture-pipe".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let registry = ProviderRunRuntimeRegistry::default();
        let old = crate::provider::initialize_claude_runtime(&run).unwrap();
        let process = old.state.owned_process();
        if captured {
            process.capture_prompt_abort().unwrap();
            process.set_prompt_abort_context(Some("cancelled-handoff-prompt"));
        }
        registry.insert_claude_runtime(run.id().into(), old.state);
        let (slot, state) = registry.take_claude_runtime(run.id()).unwrap();
        let (entered, observing) = std::sync::mpsc::sync_channel(1);
        let (release, resume) = std::sync::mpsc::sync_channel(1);
        *registry.clear_handoff_probe.lock().unwrap() = Some((entered, resume));
        let clearing = std::thread::spawn({
            let registry = registry.clone();
            let id = run.id().to_string();
            move || registry.clear_runtime(&id, false)
        });
        observing
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert!(registry.cleared_runs.lock().unwrap().contains(run.id()));
        assert!(!registry
            .retiring_claude_runs
            .lock()
            .unwrap()
            .contains_key(run.id()));
        registry.restore_claude_runtime_if_live(run.id(), &slot, state);
        let returned = slot.lock().unwrap().is_some();
        release.send(()).unwrap();
        clearing.join().unwrap();
        assert!(returned, "the actual lease returned between tombstone and retirement registration was discarded; captured={captured}");
        let fresh = crate::provider::initialize_claude_runtime(&run).unwrap();
        let identity = fresh
            .state
            .process_identity_slot()
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        registry.insert_claude_runtime(run.id().into(), fresh.state);
        assert_eq!(
            registry.claude_process_identities(),
            vec![(run.id().into(), identity)],
            "the old returned slot must never replace the same-run successor"
        );
        registry.clear_runtime(run.id(), false);
    }
}

/// A run whose real Claude child is in a long turn, and that child's process identity.
fn claude_run_in_a_turn(
    run_id: &str,
) -> (
    RuntimeProviderRun,
    ProviderRunRuntimeRegistry,
    crate::runtime::kernel_access::process::ProcessIdentity,
) {
    let run = RuntimeProviderRun::new(
        run_id,
        &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "fixture-pipe".into(),
            pty_target: None,
            pty_program: Some("/bin/sh".into()),
            pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let mut binding = crate::provider::initialize_claude_runtime(&run).unwrap();
    crate::provider::claude_runtime::submit_claude_prompt(
        &run,
        &mut binding.state,
        &crate::prompt_assembly::PromptEnvelope::new(
            "a long turn",
            "",
            vec![],
            crate::prompt_assembly::PromptManifest::current(),
        ),
    )
    .unwrap();
    let registry = ProviderRunRuntimeRegistry::default();
    registry.insert_claude_runtime(run.id().into(), binding.state);
    let identity = registry.claude_process_identities()[0].1.clone();
    (run, registry, identity)
}

/// Identity-checked cleanup guard for a test's Claude child process.
struct EndChild {
    identity: crate::runtime::kernel_access::process::ProcessIdentity,
    signals: crate::runtime::owned_process_signals::OwnedProcessSignals,
    reaped: bool,
}

impl EndChild {
    fn capture(identity: crate::runtime::kernel_access::process::ProcessIdentity) -> Self {
        assert!(
            identity.alive(),
            "fixture Claude child must be alive when capturing its witness"
        );
        let signals =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_pid(identity.pid)
                .expect("fixture Claude child witness should be captured while alive");
        Self {
            identity,
            signals,
            reaped: false,
        }
    }

    fn wait_exited(&mut self, timeout: std::time::Duration) {
        let pid = self.identity.pid as libc::pid_t;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let mut status = 0;
            let res = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if res > 0 {
                self.reaped = true;
                assert!(
                    self.identity.exited(),
                    "reaped Claude child identity should report exited"
                );
                return;
            }
            if res == -1 {
                let error = std::io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::ECHILD) => {
                        self.reaped = true;
                        assert!(
                            self.identity.exited(),
                            "waitpid returned ECHILD while the original Claude process still appeared alive"
                        );
                        return;
                    }
                    _ => panic!("waitpid({pid}) failed with unexpected error: {error}"),
                }
            }
            assert_eq!(res, 0, "unexpected waitpid return value: {res}");
            assert!(
                std::time::Instant::now() < deadline,
                "the deleted agent's Claude process still runs during the prepared reload"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

impl Drop for EndChild {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        if !self.identity.exited() {
            let _ = self.signals.kill_owned_processes();
        }
        let pid = self.identity.pid as libc::pid_t;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let mut status = 0;
            let res = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if res > 0 {
                self.reaped = true;
                break;
            }
            if res == -1 {
                match std::io::Error::last_os_error().raw_os_error() {
                    Some(libc::EINTR) => continue,
                    _ => break,
                }
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[test]
fn a_claude_turn_handed_over_to_a_hot_reload_outlives_the_runs_retirement() {
    crate::test_support::isolated_env_test!();
    let (run, registry, identity) = claude_run_in_a_turn("handed-over-turn");
    let end = EndChild::capture(identity);

    // The kernel stops for a prepared hot reload: the run's termination hands the running
    // turn over, and the actor then clears the run as for any stop.
    let prepared = crate::hot_reload::PreparedForTests::new();
    super::super::command_execution::execute_terminate_command(
        &registry,
        run.clone(),
        super::super::RunEnding::HandedOverToReload,
    )
    .unwrap();
    registry.clear_runtime(run.id(), false);

    assert!(
        registry.claude_owned_processes(run.id()).is_empty(),
        "the handed-over process is no longer this program's to retire"
    );
    assert!(registry.claude_process_identities().is_empty());
    // A retirement signals within its first polls; the next program adopts this process.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let mut status = 0;
    assert_eq!(
        unsafe { libc::waitpid(end.identity.pid as libc::pid_t, &mut status, libc::WNOHANG) },
        0,
        "the handed-over Claude process keeps running for the next program"
    );
    assert!(
        end.identity.alive(),
        "the original handed-over Claude process is still alive"
    );
    drop(prepared);
}

// Review P1 & P2 on #1873: a prepared reload still serves requests for a moment. Deleting an
// agent through DestroyAgent is a stop, not a handover, so its Claude turn ends with it.
#[test]
fn an_agent_deleted_while_a_reload_is_prepared_ends_its_claude_turn() {
    crate::test_support::isolated_env_test!();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test tokio runtime should build");
    rt.block_on(async {
        let worktree = crate::test_support::TestWorktree::new("claude-delete-during-reload");
        let mut app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                .expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let launch =
            LaunchProviderRequest::new(&session_id, "claude", "claude", "default", "default")
                .with_agent_id(&agent_id);
        let mut run = RuntimeProviderRun::new(
            "deleted-during-reload",
            &launch,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "fixture-pipe".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: Some("stdio://claude".into()),
            },
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());
        app.update_provider_run_projection(run.clone());
        let mut binding = crate::provider::initialize_claude_runtime(&run).unwrap();
        crate::provider::claude_runtime::submit_claude_prompt(
            &run,
            &mut binding.state,
            &crate::prompt_assembly::PromptEnvelope::new(
                "a long turn",
                "",
                vec![],
                crate::prompt_assembly::PromptManifest::current(),
            ),
        )
        .unwrap();
        app.providers()
            .apply_runtime_binding(
                run.id(),
                crate::provider::ProviderRuntimeBinding::Claude(binding),
            )
            .unwrap();
        let identity = app
            .providers()
            .read()
            .launched_process_identities()
            .into_iter()
            .find(|(id, _)| id == run.id())
            .expect("the live Claude run should publish its process identity")
            .1;
        let mut end = EndChild::capture(identity);

        let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity(app.clone(), 4);

        let prepared = crate::hot_reload::PreparedForTests::new();
        let request =
            crate::local::LocalDaemonRequest::DestroyAgent(crate::local::DestroyAgentRequest {
                session_id: session_id.clone(),
                agent_id: agent_id.clone(),
            });
        let command = crate::runtime::command::KernelCommand::from_local_request(
            "destroy-agent-during-reload",
            None,
            None,
            &request,
        );
        let response = router
            .dispatch(command, request)
            .await
            .expect("DestroyAgent should succeed during a prepared reload");
        assert!(
            matches!(
                response,
                crate::local::LocalDaemonResponse::AgentDestroyed { .. }
            ),
            "expected AgentDestroyed, got {response:?}"
        );

        end.wait_exited(std::time::Duration::from_secs(10));
        drop(prepared);
    });
}
