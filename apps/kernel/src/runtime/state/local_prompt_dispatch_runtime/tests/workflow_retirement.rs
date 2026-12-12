use super::*;

struct Fixture {
    // Release the synthetic reap observation before the runtime/app can drop.
    hold: crate::pty::PtyRetirementHold,
    runtime: KernelRuntimeState,
    app: Arc<Mutex<DaemonApp>>,
    session: String,
    agent: String,
    predecessor: String,
    replacement: String,
    original_pid: u32,
    original_birth: u64,
    shared_holder: Option<String>,
    _worktree: crate::test_support::TestWorktree,
}

impl Fixture {
    async fn new(shared: bool) -> Self {
        let worktree = crate::test_support::TestWorktree::new("workflow-retirement-fence");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_model("distributed-scale-shared-pty"),
            )
            .unwrap();
        let predecessor = app
            .providers()
            .start_run_provider_only(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "distributed-scale-shared-pty",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap()
            .into_run();
        crate::app::ProviderLaunchProcessRuntime::new(&mut app)
            .spawn_for_launch(&predecessor)
            .unwrap();
        app.providers_mut()
            .mark_run_running(predecessor.id())
            .unwrap();
        let original_pid = app.pty().process_id(predecessor.id()).unwrap().unwrap();
        let original_birth = crate::runtime::kernel_access::process::inspect(original_pid)
            .unwrap()
            .0
            .start;
        let shared_holder = if shared {
            let other = KernelSessionService::new(&mut app)
                .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub"))
                .unwrap();
            let request = LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(other.id());
            let holder = crate::provider::RuntimeProviderRun::new(
                "workflow-shared-holder",
                &request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "workflow-shared-holder".into(),
                    pty_target: predecessor.pty_target().map(str::to_owned),
                    pty_program: Some("/bin/sh".into()),
                    pty_args: vec!["-lc".into(), "cat".into()],
                    pty_env: Default::default(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            app.providers_mut().insert_run_for_test(holder.clone());
            crate::app::ProviderLaunchProcessRuntime::new(&mut app)
                .spawn_for_launch(&holder)
                .unwrap();
            app.providers_mut().mark_run_running(holder.id()).unwrap();
            assert_eq!(
                app.pty().process_id(holder.id()).unwrap(),
                Some(original_pid)
            );
            Some(holder.id().to_owned())
        } else {
            None
        };
        let hold = app
            .pty_mut()
            .hold_retirement_for_test(predecessor.id())
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (replacement, retired) = runtime
            .owned
            .workflow_ensure_provider_run(session.id(), agent.id(), true, Some("replacement-node"))
            .unwrap();
        assert_eq!(retired.as_deref(), Some(predecessor.id()));
        Self {
            hold,
            runtime,
            app,
            session: session.id().into(),
            agent: agent.id().into(),
            predecessor: predecessor.id().into(),
            replacement,
            original_pid,
            original_birth,
            shared_holder,
            _worktree: worktree,
        }
    }

    fn launch(&self) {
        self.runtime
            .spawn_detached_workflow_provider_launch_after_retiring(
                self.replacement.clone(),
                vec![self.predecessor.clone()],
            );
    }

    async fn until(&self, reason: &str, condition: impl Fn(&DaemonApp) -> bool) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if condition(&*self.app.lock().await) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{reason}"));
    }

    fn launch_finished(&self, id: &str) -> bool {
        !self
            .runtime
            .detached_workflow_provider_launches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(id)
    }

    async fn remove(&self, id: &str) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let cleanup = id.to_owned();
                match self
                    .runtime
                    .with_app_side_effect_blocking(move |app| {
                        crate::app::ProviderLaunchProcessRuntime::new(app).remove_run(&cleanup)
                    })
                    .await
                {
                    Ok(_) => return,
                    Err(DaemonError::PtyCleanup {
                        provider_run_id,
                        message,
                    }) if provider_run_id == id
                        && matches!(
                            message.as_str(),
                            "provider descendants have not exited; ownership retained for retry"
                                | "provider reap has not completed; ownership retained for retry"
                        ) => {}
                    Err(error) => panic!("exact fixture cleanup failed: {error}"),
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("exact fixture cleanup must finish");
    }
}

#[tokio::test]
async fn workflow_replacement_waits_for_retirement_and_rejects_target_reuse() {
    let fixture = Fixture::new(false).await;
    fixture.launch();
    tokio::time::timeout(Duration::from_secs(3), fixture.hold.entered())
        .await
        .unwrap();
    fixture.launch(); // The existing launch claim must suppress duplicate work.
    fixture
        .until(
            "retirement must retry or expose an early replacement",
            |app| {
                fixture.hold.attempts() >= 2
                    || app.pty().has_process(&fixture.replacement)
                    || fixture.launch_finished(&fixture.replacement)
            },
        )
        .await;
    {
        let mut app = fixture.app.lock().await;
        assert!(
            !app.pty().has_process(&fixture.replacement),
            "replacement cannot alias a retiring target"
        );
        assert!(
            app.pty().has_process(&fixture.predecessor),
            "predecessor witnesses stay registered"
        );
        assert!(
            !fixture.launch_finished(&fixture.replacement),
            "launch claim stays held through cleanup"
        );
        let run = app.providers().get_run(&fixture.replacement).unwrap();
        assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
        let error = crate::app::ProviderLaunchProcessRuntime::new(&mut app)
            .spawn_for_launch(&run)
            .unwrap_err();
        assert!(
            matches!(error, DaemonError::PtyCleanup { provider_run_id, message }
            if provider_run_id == fixture.replacement && message == "provider target is retiring; ownership retained for retry")
        );
        assert!(!app.pty().has_process(&fixture.replacement));
        let old = app.providers().get_run(&fixture.predecessor).unwrap();
        let error = app.pty_mut().spawn_for_run(&old).unwrap_err();
        assert!(
            matches!(error, DaemonError::PtyCleanup { provider_run_id, message }
            if provider_run_id == fixture.predecessor && message == "provider target is retiring; ownership retained for retry")
        );
        let raw = "retiring-target-raw-spawn";
        let key = app.pty().process_key(&fixture.predecessor).unwrap();
        let error = app
            .pty_mut()
            .spawn(crate::pty::PtySpawnRequest {
                process_key: key,
                provider_run_id: raw.into(),
                program: "/bin/sh".into(),
                args: vec!["-lc".into(), "cat".into()],
                env: Default::default(),
                env_remove: Vec::new(),
                working_directory: None,
                cols: 80,
                rows: 24,
                agent: Some(crate::pty::PtyAgent {
                    session_id: fixture.session.clone(),
                    agent_id: fixture.agent.clone(),
                }),
            })
            .unwrap_err();
        assert!(
            matches!(error, DaemonError::PtyCleanup { provider_run_id, message }
            if provider_run_id == raw && message == "provider target is retiring; ownership retained for retry")
        );
        assert!(!app.pty().has_process(raw));
    }
    fixture.hold.release();
    fixture
        .until(
            "replacement must launch after physical predecessor cleanup",
            |app| {
                fixture.launch_finished(&fixture.replacement)
                    && app
                        .providers()
                        .get_run(&fixture.replacement)
                        .unwrap()
                        .state()
                        == crate::provider::ProviderRunState::Running
            },
        )
        .await;
    {
        let app = fixture.app.lock().await;
        assert!(!app.pty().has_process(&fixture.predecessor));
        assert!(app.pty().has_process(&fixture.replacement));
        let pid = app.pty().process_id(&fixture.replacement).unwrap().unwrap();
        let birth = crate::runtime::kernel_access::process::inspect(pid)
            .unwrap()
            .0
            .start;
        assert_ne!((pid, birth), (fixture.original_pid, fixture.original_birth));
    }
    fixture.remove(&fixture.replacement).await;
}

#[tokio::test]
async fn replacement_cancelled_before_worker_start_still_retires_predecessor() {
    let fixture = Fixture::new(false).await;
    fixture
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&fixture.session, &fixture.replacement)
        .unwrap();
    fixture.launch();
    tokio::time::timeout(Duration::from_secs(3), fixture.hold.entered())
        .await
        .unwrap();
    fixture.hold.release();
    fixture
        .until(
            "pre-start cancellation must not abandon predecessor cleanup",
            |_| fixture.launch_finished(&fixture.replacement),
        )
        .await;
    let app = fixture.app.lock().await;
    assert!(!app.pty().has_process(&fixture.predecessor));
    assert!(!app.pty().has_process(&fixture.replacement));
}

#[tokio::test]
async fn cancelled_replacement_finishes_predecessor_cleanup_without_spawning() {
    let fixture = Fixture::new(false).await;
    fixture.launch();
    tokio::time::timeout(Duration::from_secs(3), fixture.hold.entered())
        .await
        .unwrap();
    fixture
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&fixture.session, &fixture.replacement)
        .unwrap();
    fixture.hold.release();
    fixture
        .until(
            "cancelled launch must release its claim after cleanup",
            |_| fixture.launch_finished(&fixture.replacement),
        )
        .await;
    let app = fixture.app.lock().await;
    assert!(!app.pty().has_process(&fixture.predecessor));
    assert!(!app.pty().has_process(&fixture.replacement));
    assert_eq!(
        app.providers()
            .get_run(&fixture.replacement)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
}

#[tokio::test]
async fn newer_workflow_generation_waits_without_resurrecting_cancelled_launch() {
    let fixture = Fixture::new(false).await;
    fixture.launch();
    tokio::time::timeout(Duration::from_secs(3), fixture.hold.entered())
        .await
        .unwrap();
    fixture
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&fixture.session, &fixture.replacement)
        .unwrap();
    let (newer, _) = fixture
        .runtime
        .owned
        .workflow_ensure_provider_run(&fixture.session, &fixture.agent, true, Some("newer-node"))
        .unwrap();
    assert_ne!(newer, fixture.replacement);
    fixture
        .runtime
        .spawn_detached_workflow_provider_launch(newer.clone());
    fixture
        .until(
            "newer generation must reach the retiring-target fence",
            |app| {
                fixture.hold.refused_reuses() > 0
                    || app.pty().has_process(&newer)
                    || fixture.launch_finished(&newer)
            },
        )
        .await;
    {
        let app = fixture.app.lock().await;
        assert!(
            !app.pty().has_process(&newer),
            "new generation cannot inherit a dying target"
        );
        assert!(!fixture.launch_finished(&newer));
        assert!(!app.pty().has_process(&fixture.replacement));
    }
    fixture.hold.release();
    fixture
        .until(
            "only the current generation may launch after cleanup",
            |app| {
                fixture.launch_finished(&fixture.replacement)
                    && fixture.launch_finished(&newer)
                    && app.providers().get_run(&newer).unwrap().state()
                        == crate::provider::ProviderRunState::Running
            },
        )
        .await;
    {
        let app = fixture.app.lock().await;
        assert!(!app.pty().has_process(&fixture.predecessor));
        assert!(!app.pty().has_process(&fixture.replacement));
        assert!(app.pty().has_process(&newer));
    }
    fixture.remove(&newer).await;
}

#[tokio::test]
async fn shared_pty_holder_is_not_retired_with_one_workflow_alias() {
    let fixture = Fixture::new(true).await;
    fixture.launch();
    fixture
        .until("shared owner permits normal workflow launch", |app| {
            fixture.launch_finished(&fixture.replacement)
                && app
                    .providers()
                    .get_run(&fixture.replacement)
                    .unwrap()
                    .state()
                    == crate::provider::ProviderRunState::Running
        })
        .await;
    let holder = fixture.shared_holder.as_ref().unwrap();
    {
        let mut app = fixture.app.lock().await;
        assert!(
            !fixture.hold.was_entered(),
            "shared detach must not signal or pause the holder"
        );
        assert!(!app.pty().has_process(&fixture.predecessor));
        assert_eq!(
            app.pty().process_id(holder).unwrap(),
            Some(fixture.original_pid)
        );
        assert_eq!(
            app.pty().process_id(&fixture.replacement).unwrap(),
            Some(fixture.original_pid)
        );
        assert_eq!(
            app.pty_mut().poll_process_state(holder).unwrap(),
            crate::pty::PtyProcessState::Running,
            "the other owner is physically live after the workflow alias retires"
        );
    }
    fixture.hold.release();
    fixture.remove(&fixture.replacement).await;
    fixture.remove(holder).await;
}

impl Fixture {
    /// A newer generation launches while the cancelled replacement's predecessor still retires.
    async fn newer_launch_over_retiring_target(&self) -> String {
        self.launch();
        tokio::time::timeout(Duration::from_secs(3), self.hold.entered())
            .await
            .unwrap();
        self.runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&self.session, &self.replacement)
            .unwrap();
        let (newer, _) = self
            .runtime
            .owned
            .workflow_ensure_provider_run(&self.session, &self.agent, true, Some("newer-node"))
            .unwrap();
        self.runtime
            .spawn_detached_workflow_provider_launch(newer.clone());
        newer
    }

    /// The launch settled as failed with `cause`, and the old process stays fenced.
    async fn assert_failed_while_fenced(&self, newer: &str, cause: &str, within: Duration) {
        tokio::time::timeout(within, async {
            while !self.launch_finished(newer) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the launch settles");
        let mut app = self.app.lock().await;
        let run = app.providers().get_run(newer).unwrap();
        assert_ne!(run.state(), crate::provider::ProviderRunState::Starting);
        assert!(
            run.terminal_diagnostic()
                .is_some_and(|text| text.contains(cause)),
            "the launch reports its cause: {:?}",
            run.terminal_diagnostic()
        );
        assert!(!app.pty().has_process(newer));
        assert!(app.pty().has_process(&self.predecessor));
        let old = app.providers().get_run(&self.predecessor).unwrap();
        assert!(
            app.pty_mut().spawn_for_run(&old).is_err(),
            "the old process stays fenced"
        );
    }
}

#[tokio::test]
async fn launch_over_a_target_that_cannot_retire_fails_with_its_cause() {
    let fixture = Fixture::new(false).await;
    let newer = fixture.newer_launch_over_retiring_target().await;
    fixture.hold.fail(true);
    fixture
        .assert_failed_while_fenced(&newer, "process table unreadable", Duration::from_secs(10))
        .await;
    fixture.hold.fail(false);
    fixture.hold.release();
    fixture.remove(&fixture.predecessor).await;
}

#[tokio::test]
async fn launch_over_a_reap_that_stays_pending_fails_after_its_bound() {
    let fixture = Fixture::new(false).await;
    let newer = fixture.newer_launch_over_retiring_target().await;
    fixture
        .assert_failed_while_fenced(&newer, "retiring", Duration::from_secs(45))
        .await;
    fixture.hold.release();
    fixture.remove(&fixture.predecessor).await;
}

#[tokio::test]
async fn idle_stall_redispatch_retires_predecessor_before_launching_replacement() {
    let worktree = crate::test_support::TestWorktree::new("idle-stall-redispatch-fence");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-idle-stall-redispatch",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("default"))
        .unwrap();
    let predecessor = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(session.id(), "dev-stub", "dev-stub", "default", "default")
                .with_agent_id(agent.id()),
        )
        .unwrap()
        .into_run();
    crate::app::ProviderLaunchProcessRuntime::new(&mut app)
        .spawn_for_launch(&predecessor)
        .unwrap();
    app.providers_mut()
        .mark_run_running(predecessor.id())
        .unwrap();
    app.sessions_mut()
        .set_active_provider_run(session.id(), Some(predecessor.id().to_string()))
        .unwrap();
    let original_pid = app.pty().process_id(predecessor.id()).unwrap().unwrap();
    let hold = app
        .pty_mut()
        .hold_retirement_for_test(predecessor.id())
        .unwrap();

    let prompt = PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "redispatch after idle stall",
        PromptStatus::Queued,
    );
    let prompt_id = match app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .unwrap()
    {
        PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
        PromptSubmissionOutcome::Queued { .. } => panic!("prompt should start immediately"),
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(predecessor.id().to_string()),
        None,
    )
    .unwrap();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .connector_adapter_processes
        .register_sleep_process_for_test(predecessor.id())
        .await;
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_prompt_submit_for_test(
            session.id().to_string(),
            predecessor.id().to_string(),
            agent.id().to_string(),
            prompt_id,
            Err(DaemonError::IdleProviderProcessExited {
                provider_run_id: predecessor.id().to_string(),
            }),
        );
    runtime.reap_structured_prompt_jobs_and_dispatch();

    tokio::time::timeout(Duration::from_secs(3), hold.entered())
        .await
        .expect("predecessor retirement must enter the PTY retirement hold");
    tokio::time::timeout(Duration::from_secs(3), async {
        while hold.attempts() < 2 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("retirement retry should observe the hold");

    {
        let runs = runtime.owned.provider_store.list_runs();
        assert_eq!(
            runs.len(),
            1,
            "idle-stall redispatch must NOT create or launch a replacement run while predecessor retirement is still in progress: {runs:?}"
        );
        assert_eq!(runs[0].id(), predecessor.id());
        assert!(app.lock().await.pty().has_process(predecessor.id()));
    }

    hold.release();

    let replacement_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(run) = runtime
                .owned
                .provider_store
                .get_run_for_agent(session.id(), agent.id())
                .filter(|run| {
                    run.id() != predecessor.id()
                        && run.state() == crate::provider::ProviderRunState::Running
                })
            {
                return run.id().to_string();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect(
        "replacement run should launch and become Running once predecessor retirement completes",
    );

    assert!(
        !app.lock().await.pty().has_process(predecessor.id()),
        "predecessor PTY process must be removed"
    );
    assert!(
        !runtime
            .owned
            .provider_process_tracking
            .read()
            .run_processes
            .contains_key(predecessor.id()),
        "predecessor process tracking must be cleared"
    );
    assert!(
        !runtime
            .owned
            .connector_adapter_processes
            .has_run_for_test(predecessor.id())
            .await,
        "predecessor warm connector adapters must be shut down"
    );
    let replacement_pid = app
        .lock()
        .await
        .pty()
        .process_id(&replacement_id)
        .unwrap()
        .expect("replacement run should have a live PTY PID");
    assert_ne!(replacement_pid, original_pid);

    let _ = runtime
        .finish_provider_process_retirement(&replacement_id)
        .await;
}

#[tokio::test]
async fn detached_workflow_launch_propagates_focus_generation_and_respects_explicit_focus() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let worktree = crate::test_support::TestWorktree::new("workflow-launch-focus-gen");
    let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_agent_defaults(
            crate::session::SessionAgentDefaults::new("dev-stub").with_model("default"),
        ))
        .unwrap();
    let agent_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_model("default")
                .with_alias("agent-b"),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    // 1) Normal detached workflow launch with no intervening focus change publishes its run.
    let (wf_run_1, _) = runtime
        .owned
        .workflow_ensure_provider_run(session.id(), agent_a.id(), false, None)
        .expect("workflow run 1 should start");
    let (_, gen_after_wf_1) = runtime
        .owned
        .session_store
        .active_provider_run_and_focus_generation(session.id())
        .unwrap();
    assert!(
        gen_after_wf_1 > 0,
        "starting a workflow launch advances focus generation"
    );
    // Simulate active_provider_run_id temporarily cleared while focus_generation stays unchanged
    // so only a launch carrying the real captured focus_generation (not hardcoded 0) can publish.
    runtime
        .owned
        .session_store
        .set_active_provider_run(session.id(), None)
        .unwrap();
    runtime.spawn_detached_workflow_provider_launch_after_retiring(wf_run_1.clone(), Vec::new());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if runtime
                .owned
                .provider_store
                .get_run(&wf_run_1)
                .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("workflow run 1 should finish");
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_provider_run_id(),
        Some(wf_run_1.as_str()),
        "detached workflow launch must carry its real captured focus_generation to publish when no explicit focus intervened"
    );

    // 2) Detached workflow launch completing after an intervening explicit focus change must NOT overwrite focus.
    let (wf_run_2, retired) = runtime
        .owned
        .workflow_ensure_provider_run(session.id(), agent_a.id(), true, Some("node-2"))
        .expect("workflow run 2 should start");
    let started_b = runtime
        .owned
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "sonnet",
            )
            .with_agent_id(agent_b.id()),
        )
        .expect("agent B launch should start");
    let run_b = runtime
        .owned
        .finish_provider_launch_success(&started_b, None)
        .expect("agent B launch should finish");
    runtime
        .owned
        .focus_agent(
            session.id(),
            agent_b.id(),
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .expect("explicit focus on agent B should succeed");

    runtime.spawn_detached_workflow_provider_launch_after_retiring(
        wf_run_2.clone(),
        retired.into_iter().collect(),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if runtime
                .owned
                .provider_store
                .get_run(&wf_run_2)
                .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("workflow run 2 should finish");
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_provider_run_id(),
        Some(run_b.id()),
        "detached workflow launch must not overwrite active_provider_run_id after an intervening explicit focus change"
    );
    let _ = runtime.finish_provider_process_retirement(&wf_run_2).await;
    let _ = runtime.finish_provider_process_retirement(&wf_run_1).await;
}
