pub(super) fn test_resources() -> crate::runtime::process_resources::PreparedDomain {
    let resources = crate::runtime::process_resources::PreparedDomain::new("test").unwrap();
    // A test's process outlives the domain it passes to `spawn`: its run
    // stays for the test binary's life, as a watch would hold it.
    std::mem::forget(resources.run().unwrap());
    resources
}

use super::*;

/// Wake markers are host-wide; concurrent tests must not share one.
fn w() -> String {
    format!(
        "a03-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    )
}

#[cfg(target_os = "linux")]
#[test]
fn a03_signal_guard_rejects_a_group_outside_the_owned_session() {
    use std::os::unix::process::CommandExt;
    let child = crate::process_spawn::command("sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let owned: Owned = Arc::new(std::sync::Mutex::new(OwnedChild::new(child, &w()).unwrap()));
    let refused = !signal_owned_session(&owned, 0);
    let mut child = owned.lock().unwrap();
    assert!(child.child.id() > 1);
    child.child.kill().unwrap();
    child.child.wait().unwrap();
    assert!(
        refused,
        "a handle without an isolated owned session cannot authorize a group signal"
    );
}

/// Managed isolation configured for one env-isolated test process.
#[cfg(target_os = "linux")]
fn managed_isolation_fixture() -> (PathBuf, PathBuf, PathBuf) {
    let scratch = std::env::temp_dir().join(format!("chariox-a03-iso-{}", std::process::id()));
    let (home, provider, workspace) = (
        scratch.join("chariox-home"),
        scratch.join("provider-home"),
        scratch.join("workspace"),
    );
    for dir in [&home.join("state"), &provider, &workspace] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(home.join("state/vault"), "protected").unwrap();
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &provider);
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_BWRAP", "/usr/bin/bwrap");
    std::env::set_var("CHARIOX_HOME", &home);
    (scratch, home, workspace.canonicalize().unwrap())
}

#[cfg(target_os = "linux")]
#[test]
fn a03_watched_process_launches_through_managed_isolation() {
    crate::test_support::isolated_env_test!();
    let (scratch, _home, workspace) = managed_isolation_fixture();
    let argv: Vec<String> = vec!["/bin/sh".into(), "-c".into(), "true".into()];
    let removed: Vec<String> = ENV_ALLOW.iter().map(|k| k.to_string()).collect();
    let resources = test_resources();
    let watched = command(
        &w(),
        &argv,
        &workspace,
        &BTreeMap::new(),
        &removed,
        &resources,
    )
    .unwrap();
    let managed = crate::provider::managed_isolated_utility_command(
        "/bin/sh",
        argv[1..].to_vec(),
        BTreeMap::from([(
            super::super::agent_process_group::WAKE_MARKER_ENV.to_string(),
            w(),
        )]),
        Some(workspace.clone()),
        "managed-command",
    )
    .unwrap();
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    let _ = std::fs::remove_dir_all(&scratch);
    let args = watched.get_args().collect::<Vec<_>>();
    let managed_args = managed.get_args().collect::<Vec<_>>();
    // It joins its run between fork and exec, so the boundary starts it.
    assert_eq!(watched.get_program(), "/usr/bin/bwrap");
    assert_eq!(
        args, managed_args,
        "a watched process gets exactly the managed command isolation boundary"
    );
    assert_eq!(watched.get_current_dir(), managed.get_current_dir());
}

#[cfg(target_os = "linux")]
#[test]
fn a03_unmanaged_watched_process_keeps_the_allowed_environment() {
    crate::test_support::isolated_env_test!();
    std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");
    let env = BTreeMap::from([
        ("XDG_RUNTIME_DIR".to_string(), "/run/user/4242".to_string()),
        ("GH_CONFIG_DIR".to_string(), "/srv/gh".to_string()),
    ]);
    let argv: Vec<String> = vec!["/bin/sh".into(), "-c".into(), "true".into()];
    let resources = test_resources();
    let watched = command(&w(), &argv, &std::env::temp_dir(), &env, &[], &resources).unwrap();
    let envs: BTreeMap<_, _> = watched
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
        .collect();
    for (key, value) in env {
        assert_eq!(envs.get(&key), Some(&value), "{key} reaches the process");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a03_managed_watched_process_is_isolated_and_settles_its_namespace() {
    use std::io::BufRead;
    crate::test_support::isolated_env_test!();
    let (scratch, home, workspace) = managed_isolation_fixture();
    let vault = home.join("state/vault");
    let script = format!(
        "test -e {} && echo exposed || echo isolated; sleep 30 & sleep 31",
        vault.display()
    );
    let wake = format!("a03-iso-{}", std::process::id());
    let mut child = spawn(
        &wake,
        &["/bin/sh".into(), "-c".into(), script],
        &workspace,
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let processes = WatchedProcesses::default();
    let owned: Owned = Arc::new(std::sync::Mutex::new(
        OwnedChild::new(child, &wake).unwrap(),
    ));
    processes
        .live
        .lock()
        .unwrap()
        .insert(wake.clone(), owned.clone());
    let marked = || super::super::agent_process_group::marked_count_for_test(&wake);
    let running = marked();
    assert!(processes.terminate(&wake));
    let deadline = Instant::now() + Duration::from_secs(10);
    while owned.lock().unwrap().poll().ok().flatten().is_none() {
        assert!(Instant::now() < deadline, "isolated session must settle");
        std::thread::sleep(Duration::from_millis(50));
    }
    let survivors = marked();
    let _ = std::fs::remove_dir_all(&scratch);
    assert_eq!(line.trim(), "isolated", "protected state is hidden");
    assert!(running >= 2, "the workload ran inside the sandbox");
    assert_eq!(survivors, 0, "no sandboxed descendant outlives the session");
}

#[cfg(target_os = "linux")]
fn nested_escaped_child(wake: &str) -> Child {
    // The setsid child owns another resisting child. Both retain the marker;
    // the grandchild becomes an eligible orphan only after its parent exits.
    let script = "import os,signal\nif os.fork()==0:\n os.setsid()\n signal.signal(signal.SIGTERM,signal.SIG_IGN)\n r,w=os.pipe()\n if os.fork()==0:\n  os.close(r)\n  os.write(w,b'r')\n  while True: signal.pause()\n os.close(w)\n os.read(r,1)\n print('ready',flush=True)\n while True: signal.pause()\nwhile True: signal.pause()";
    let mut child = spawn(
        wake,
        &["python3".into(), "-c".into(), script.into()],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(child.stdout.take().unwrap()),
        &mut line,
    )
    .unwrap();
    assert_eq!(line.trim(), "ready");
    child
}

#[cfg(target_os = "linux")]
fn cleanup_nested(wake: &str) {
    use super::super::agent_process_group::{marked_count_for_test, reap_orphans};
    let deadline = Instant::now() + Duration::from_secs(5);
    while marked_count_for_test(wake) != 0 {
        let _ = reap_orphans(&[(wake.to_owned(), 0)].into());
        assert!(
            Instant::now() < deadline,
            "MP-11 R2: own test subtree cleanup"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn review_r2_restart_confirms_the_nested_escaped_subtree() {
    use super::super::agent_process_group::{marked_count_for_test, reap_orphans};
    let wake = w();
    let mut child = nested_escaped_child(&wake);
    assert!(child.id() > 1);
    child.kill().unwrap();
    child.wait().unwrap();
    let stopped = reap_orphans(&[(wake.clone(), 0)].into());
    let survivors = marked_count_for_test(&wake);
    cleanup_nested(&wake);
    assert_eq!(
        survivors, 0,
        "MP-11 R2: recovery returned while escaped descendants still execute: {stopped:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn review_r2_cancellation_confirms_the_nested_escaped_subtree() {
    use super::super::agent_process_group::marked_count_for_test;
    let wake = w();
    let child = nested_escaped_child(&wake);
    let owned: Owned = Arc::new(std::sync::Mutex::new(
        OwnedChild::new(child, &wake).unwrap(),
    ));
    // The sandbox that keeps the kernel's state away, the command and its two descendants.
    assert_eq!(marked_count_for_test(&wake), 4);
    assert!(signal_owned_session(&owned, libc::SIGTERM));
    let deadline = Instant::now() + Duration::from_secs(5);
    while owned.lock().unwrap().poll().ok().flatten().is_none() {
        assert!(Instant::now() < deadline, "MP-11 R2: own leader settlement");
        std::thread::sleep(Duration::from_millis(20));
    }
    let survivors = marked_count_for_test(&wake);
    cleanup_nested(&wake);
    assert_eq!(
        survivors, 0,
        "MP-11 R2: physical settlement preceded subtree exit"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelled_child_retains_resources_cases() {
    {
        eprintln!("case: review_r3_cancelled_child_retains_delegation_until_process_exit");
        cancelled_child_retains_resources(false).await;
    }
    {
        eprintln!(
            "case: review_r3_matched_child_retains_delegation_and_workflow_until_process_exit"
        );
        cancelled_child_retains_resources(true).await;
    }
}

#[cfg(target_os = "linux")]
async fn cancelled_child_retains_resources(matched: bool) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Outcome};
    let worktree = crate::test_support::TestWorktree::new("review-r3");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    let (room, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, room.id(), parent.id());
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(room.id(), "dev-stub")
                .with_parent_agent_id(parent.id()),
        )
        .unwrap();
    let store = app.durable_state_store();
    let parent_task = app
        .sessions()
        .get_session(room.id())
        .unwrap()
        .active_prompt_for_agent(parent.id())
        .unwrap()
        .id()
        .to_owned();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: child.id().into(),
            prompt: "child-turn".into(),
            run: Some("run".into()),
            now,
        })
        .unwrap();
    // MP-08 / MP-11: mirror the admitted prompt's explicit correlation.
    // Beginning an arbitrary turn on the same agent grants no delegation.
    store
        .agent_lifecycle(Operation::BindDelegate {
            parent_task,
            child_task: "child-turn".into(),
        })
        .unwrap();
    assert_eq!(
        store
            .agent_tasks(Some(room.id()), Some(parent.id()))
            .unwrap()[0]
            .obligations[0]
            .completion_task_id
            .as_deref(),
        Some("child-turn")
    );
    let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id":w(), "task_id":"child-turn", "room_id":room.id(), "agent_id":child.id(), "registration_id":format!("completion-{}", w()), "kind":"process", "label":"resisting child", "state":"starting", "created_at_ms":now, "verified_at_ms":null, "next_due_ms":null, "interval_ms":null, "command":["python3"], "match_text":null, "matched_at_ms":null, "pid":null, "exit_code":null, "fire_count":0, "missed_fires":0, "last_fired_at_ms":null, "last_sequence":null, "last_delivery":null, "last_delivered_at_ms":null, "last_acknowledged_at_ms":null, "alerted_sequence":null
        })).unwrap();
    store
        .agent_lifecycle(Operation::CreateWake {
            task: "child-turn".into(),
            prompt: "child-turn".into(),
            wake: wake.clone(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::BindWorkflow {
            task: "child-turn".into(),
            prompt: "child-turn".into(),
            run: "watched-workflow".into(),
            node: "node".into(),
        })
        .unwrap();
    let mut process = spawn(&wake.id, &["python3".into(), "-c".into(), "import signal; signal.signal(signal.SIGTERM,signal.SIG_IGN); print('ready',flush=True); signal.pause()".into()], worktree.path(), &BTreeMap::new(), &[], &test_resources()).unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(process.stdout.take().unwrap()),
        &mut line,
    )
    .unwrap();
    store
        .agent_lifecycle(Operation::ProcessStarted {
            id: wake.id.clone(),
            pid: process.id(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: "child-turn".into(),
            prompt: "child-turn".into(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "watch".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.id().into(),
            agent: child.id().into(),
            prompt: "child-turn".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    if matched {
        store
            .agent_lifecycle(Operation::ProcessMatched {
                id: wake.id.clone(),
                line: "ready".into(),
                now,
            })
            .unwrap();
    }
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let state = router.runtime_state();
    let owned: Owned = Arc::new(std::sync::Mutex::new(
        OwnedChild::new(process, &wake.id).unwrap(),
    ));
    state
        .owned
        .agent_wakes
        .processes
        .live
        .lock()
        .unwrap()
        .insert(wake.id.clone(), owned.clone());
    let store = &state.owned.durable_state_store;
    let child_task = store
        .agent_tasks(Some(room.id()), Some(child.id()))
        .unwrap()
        .remove(0);
    assert_eq!(child_task.state, ExecutionState::Waiting);
    let Outcome::Task(cancelled) = store
        .agent_lifecycle(Operation::CancelTask {
            task: child_task.task_id,
            owner: room.owner_user_id().into(),
            revision: child_task.revision,
        })
        .unwrap()
    else {
        panic!()
    };
    state.cancel_agent_task_resources(&cancelled).await.unwrap();
    let after_cancel = store
        .agent_tasks(Some(room.id()), Some(parent.id()))
        .unwrap()[0]
        .obligations[0]
        .status
        .clone();
    state.sweep_agent_lifecycle().await.unwrap();
    let after_sweep = store
        .agent_tasks(Some(room.id()), Some(parent.id()))
        .unwrap()[0]
        .obligations[0]
        .status
        .clone();
    state
        .owned
        .agent_store
        .set_agent_state(child.id(), crate::agent::AgentState::Error)
        .unwrap();
    state.sweep_agent_lifecycle().await.unwrap();
    let after_error_sweep = store
        .agent_tasks(Some(room.id()), Some(parent.id()))
        .unwrap()[0]
        .obligations[0]
        .status
        .clone();
    let retained_child = store
        .agent_tasks(Some(room.id()), Some(parent.id()))
        .unwrap()[0]
        .obligations[0]
        .completion_task_id
        .clone();
    let workflow_unsettled = state
        .owned
        .workflow_agent_tasks_unsettled(room.id(), "watched-workflow")
        .unwrap();
    let still_running = owned.lock().unwrap().poll().unwrap().is_none();
    // Always settle our test process before reporting a regression.
    assert!(signal_owned_session(&owned, libc::SIGKILL));
    let deadline = Instant::now() + Duration::from_secs(5);
    while owned.lock().unwrap().poll().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    store
        .agent_lifecycle(Operation::ProcessExited {
            id: wake.id.clone(),
            exit_code: Some(137),
            tail: String::new(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    state.sweep_agent_lifecycle().await.unwrap();
    let settled = store
        .agent_tasks(Some(room.id()), Some(parent.id()))
        .unwrap()[0]
        .obligations[0]
        .status
        .clone();
    assert!(
        workflow_unsettled,
        "MP-11 R3: cancelled workflow still owns the watcher"
    );
    assert!(
        !state
            .owned
            .workflow_agent_tasks_unsettled(room.id(), "watched-workflow")
            .unwrap(),
        "MP-11 R3: physical exit releases the workflow"
    );
    assert!(
        still_running,
        "MP-11 R3: resisting watcher remains physically alive during cancellation"
    );
    assert_eq!(
        retained_child.as_deref(),
        Some("child-turn"),
        "MP-11 R3: cancellation and failure retain the admitted child identity"
    );
    assert_eq!(
        (after_cancel, after_sweep, after_error_sweep),
        ("open".to_owned(), "open".to_owned(), "open".to_owned()),
        "MP-11 R3: cancellation and delegate sweep must retain a child with owned resources"
    );
    assert_ne!(
        settled, "open",
        "MP-11 R3: physical exit releases the delegation"
    );
}

/// A yielded agent with one watched process per entry of `argvs`.
#[cfg(target_os = "linux")]
pub(super) struct YieldedWatches {
    _worktree: crate::test_support::TestWorktree,
    pub(super) room: String,
    pub(super) agent: String,
    pub(super) state: KernelRuntimeState,
    pub(super) wakes: Vec<AgentWake>,
}

#[cfg(target_os = "linux")]
pub(super) async fn yield_on_watches(argvs: Vec<Vec<String>>) -> YieldedWatches {
    yield_on_watches_with(argvs, WatchRig::default()).await
}

/// How the watches of a rig are armed.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct WatchRig {
    pub(super) match_text: Option<&'static str>,
    /// A worker's leased process: its wake lives in a receipt, not in the
    /// wake ledger, and no agent yields on it here.
    pub(super) leased: bool,
}

#[cfg(target_os = "linux")]
pub(super) async fn yield_on_watches_with(
    argvs: Vec<Vec<String>>,
    rig: WatchRig,
) -> YieldedWatches {
    let worktree = crate::test_support::TestWorktree::new("watched-tail");
    let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        // A delivered wake starts the agent's provider, and the test's runtime
        // waits for that start when it ends: the stand-in starts at once.
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let store = app.durable_state_store();
    store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "tail-turn".into(),
            run: Some("run".into()),
            now,
        })
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    let state = router.runtime_state();
    let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "run",
        room.id().into(),
        Some(agent.id().to_string()),
        "codex".into(),
    );
    let mut wakes = Vec::new();
    for (n, argv) in argvs.into_iter().enumerate() {
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
                "id":format!("{}-{n}", w()), "task_id":"tail-turn", "room_id":room.id(), "agent_id":agent.id(), "registration_id":format!("completion-{}-{n}", w()), "kind":"process", "label":format!("watched-{n}"), "state":"starting", "created_at_ms":now, "verified_at_ms":null, "next_due_ms":null, "interval_ms":null, "command":argv, "match_text":rig.match_text, "matched_at_ms":null, "pid":null, "exit_code":null, "fire_count":0, "missed_fires":0, "last_fired_at_ms":null, "last_sequence":null, "last_delivery":null, "last_delivered_at_ms":null, "last_acknowledged_at_ms":null, "alerted_sequence":null
            })).unwrap();
        if rig.leased {
            let receipt = crate::durable_state::agent_lifecycle::LeasedProcessReceipt {
                job: None,
                binding: crate::durable_state::agent_lifecycle::LeasedProcessBinding {
                    worker_kernel_id: "worker".into(),
                    worker_machine_id: "machine".into(),
                    execution_lease_id: "lease".into(),
                    leased_agent_id: "leased".into(),
                    home_prompt_id: "tail-turn".into(),
                    worker_provider_run_id: "run".into(),
                },
                command_digest: String::new(),
                worker_boot_id: "boot".into(),
                process_start_ticks: None,
                matched_line: None,
                output_tail: String::new(),
                revision: 1,
                backing_room: room.id().into(),
                backing_agent: agent.id().into(),
                wake: wake.clone(),
            };
            store
                .agent_lifecycle(Operation::LeasedProcess(
                    crate::durable_state::agent_lifecycle::LeasedProcessMutation::Intent(receipt),
                ))
                .unwrap();
        }
        state
            .start_agent_process(
                wake.clone(),
                wake.command.clone(),
                worktree.path().to_path_buf(),
                "tail-turn",
                "tail-turn",
                &run,
            )
            .await
            .unwrap();
        wakes.push(wake);
    }
    let store = &state.owned.durable_state_store;
    if rig.leased {
        return YieldedWatches {
            room: room.id().into(),
            agent: agent.id().into(),
            _worktree: worktree,
            state,
            wakes,
        };
    }
    store
        .agent_lifecycle(Operation::Yield {
            task: "tail-turn".into(),
            prompt: "tail-turn".into(),
            registrations: wakes.iter().map(|w| w.registration_id.clone()).collect(),
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "watch".into(),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Settle {
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "tail-turn".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap();
    YieldedWatches {
        room: room.id().into(),
        agent: agent.id().into(),
        _worktree: worktree,
        state,
        wakes,
    }
}

#[cfg(target_os = "linux")]
impl YieldedWatches {
    /// The first inbox event of the agent that `pick` returns, within 30 s.
    pub(super) async fn inbox_event<T>(
        &self,
        pick: impl Fn(&crate::durable_state::agent_lifecycle::InboxEvent) -> Option<T>,
    ) -> T {
        let store = &self.state.owned.durable_state_store;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            // The scheduler loop is not running in this rig.
            self.state.deliver_process_waits();
            let events = store.agent_inbox(&self.room, &self.agent, 0).unwrap();
            if let Some(found) = events.iter().find_map(&pick) {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "the agent was never told: {:?} {:?}",
                store
                    .agent_wakes(Some(&self.room), Some(&self.agent))
                    .unwrap()
                    .into_iter()
                    .map(|w| (w.state, w.exit_code))
                    .collect::<Vec<_>>(),
                events.into_iter().map(|e| e.kind).collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Runs `argv` as a watched process of a yielded agent and returns the
/// output tail its end delivers to the inbox.
#[cfg(target_os = "linux")]
async fn tail_of_watched_end(argv: Vec<String>) -> String {
    yield_on_watches(vec![argv])
        .await
        .inbox_event(|event| {
            event.payload["public_answer"]["output_tail"]
                .as_str()
                .map(str::to_owned)
        })
        .await
}

/// A watched command the memory controller stops reaches the agent with
/// the reason, not as a bare exit 137.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_watched_command_stopped_for_memory_delivers_the_reason() {
    crate::test_support::isolated_env_test!();
    std::env::set_var("CHARIOX_PROCESS_MEMORY_LIMIT_MIB", "64");
    let grow = "import time\nb=[]\nwhile True:\n b.append(bytearray(8*1048576)); time.sleep(0.1)";
    let tail = tail_of_watched_end(vec!["python3".to_string(), "-c".into(), grow.into()]).await;
    std::env::remove_var("CHARIOX_PROCESS_MEMORY_LIMIT_MIB");
    assert!(
        tail.contains("stopped this command at its owner-set memory cap of 64 MiB"),
        "the agent was not told why: {tail:?}"
    );
}

/// The av7 stall: the agent waits for a file that a process of its own
/// would have written, and the memory controller killed that process.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "sets memory.max on a cgroup unit: run with --ignored inside a throwaway delegated cgroup"]
async fn an_agent_waiting_on_a_file_is_woken_when_its_own_process_is_oom_killed() {
    crate::test_support::isolated_env_test!();
    let waiting = vec![
        "bash".into(),
        "-c".into(),
        "until [ -f never-written ]; do sleep 0.2; done".into(),
    ];
    let script = "unit=$(dirname /sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)); \
            echo 0 > $unit/memory.swap.max; echo 134217728 > $unit/memory.max; \
            exec python3 -c 'import time; b=bytearray(512*1024*1024); time.sleep(30)'";
    let producer = vec!["bash".into(), "-c".into(), script.into()];
    let rig = yield_on_watches(vec![waiting.clone(), producer]).await;
    let told = rig
        .inbox_event(|event| {
            (event.kind == "scope_process_killed")
                .then(|| event.payload.to_string())
                .filter(|payload| payload.contains(&rig.wakes[0].id))
        })
        .await;
    assert!(told.contains("killed: out of memory"), "{told}");
    let waiting_wake = rig
        .state
        .owned
        .durable_state_store
        .agent_wakes(Some(&rig.room), Some(&rig.agent))
        .unwrap()
        .into_iter()
        .find(|wake| wake.id == rig.wakes[0].id)
        .unwrap();
    assert_eq!(
        waiting_wake.state, "running",
        "the wait itself is not ended"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_signalled_watched_process_names_the_signal() {
    crate::test_support::isolated_env_test!();
    let tail = tail_of_watched_end(vec!["bash".into(), "-c".into(), "kill -TERM $$".into()]).await;
    assert!(
        tail.contains("killed by signal 15 (SIGTERM)"),
        "the agent was not told why: {tail:?}"
    );
}

#[test]
fn a03_signal_guard_rejects_reserved_and_invalid_targets() {
    for pid in [0, 1, u32::MAX, (i32::MAX as u32) + 1] {
        assert!(!signal_session(pid, 1, 0), "pid {pid} must be rejected");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a03_terminate_settles_the_owned_group_only_while_unreaped() {
    let processes = WatchedProcesses::default();
    let mut child = spawn(
        &w(),
        &["sh".into(), "-c".into(), "echo ready; exec sleep 30".into()],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    // Asked once it runs: a SIGTERM that arrives while the sandbox is still
    // starting its program is dropped, and the SIGKILL after the grace ends it.
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(child.stdout.take().unwrap()),
        &mut String::new(),
    )
    .unwrap();
    let owned: Owned = Arc::new(std::sync::Mutex::new(OwnedChild::new(child, &w()).unwrap()));
    processes.live.lock().unwrap().insert(w(), owned.clone());
    assert!(processes.terminate(&w()));
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = owned.lock().unwrap().poll().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "terminated session must settle");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        crate::provider::state_confinement::confined_program_signal(&status),
        Some(libc::SIGTERM),
        "the program ends by the SIGTERM, not the SIGKILL that follows"
    );
    assert!(
        !processes.terminate(&w()),
        "a reaped leader is never signalled"
    );
    assert!(!processes.terminate("unknown"));
}

#[cfg(target_os = "linux")]
#[test]
fn a03_signal_guard_rejects_a_stale_birth_identity() {
    let child = spawn(
        &w(),
        &["sleep".into(), "30".into()],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let owned: Owned = Arc::new(std::sync::Mutex::new(OwnedChild::new(child, &w()).unwrap()));
    owned.lock().unwrap().birth += 1;
    assert!(
        !signal_owned_session(&owned, 0),
        "a reused or stale process identity must never authorize a signal"
    );
    let mut child = owned.lock().unwrap();
    assert!(child.child.id() > 1);
    child.child.kill().unwrap();
    child.child.wait().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn resisting_descendant_cases() {
    {
        eprintln!("case: a03_termination_settles_a_resisting_descendant_after_its_leader_exits");
        verify_resisting_descendant(false);
    }
    {
        eprintln!("case: a03_termination_settles_a_descendant_that_changes_its_process_group");
        verify_resisting_descendant(true);
    }
}

#[cfg(target_os = "linux")]
fn verify_resisting_descendant(change_group: bool) {
    use std::io::BufRead;
    let script = "import os, signal\nr,w=os.pipe()\np=os.fork()\nif p==0:\n os.close(r)\n signal.signal(signal.SIGTERM,signal.SIG_IGN)\n os.write(w,b'r')\n os.close(w)\n while True: signal.pause()\nos.close(w)\nos.read(r,1)\nprint(p,flush=True)\nwhile True: signal.pause()";
    let script = if change_group {
        script.replace(
            "os.close(r)\n signal.signal",
            "os.close(r)\n os.setpgid(0,0)\n signal.signal",
        )
    } else {
        script.into()
    };
    let mut child = spawn(
        &w(),
        &["python3".into(), "-c".into(), script],
        &std::env::temp_dir(),
        &BTreeMap::new(),
        &[],
        &super::tests::test_resources(),
    )
    .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let descendant: libc::pid_t = line.trim().parse().unwrap();
    assert!(descendant > 1);
    // A pidfd pins this test-created descendant for cleanup even if the
    // assertion fails; never use an unverified PID or group fallback.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, descendant, 0) as libc::c_int };
    assert!(fd >= 0);
    let owned: Owned = Arc::new(std::sync::Mutex::new(OwnedChild::new(child, &w()).unwrap()));
    assert!(signal_owned_session(&owned, libc::SIGTERM));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut status = None;
    while Instant::now() < deadline {
        let mut child = owned.lock().unwrap();
        status = child.poll().ok().flatten();
        if status.is_some() {
            break;
        }
        drop(child);
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let settled = unsafe { libc::poll(&mut pfd, 1, 1_000) > 0 };
    if !settled {
        // fd came from the reserved-target-checked child above.
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd,
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            );
        }
    }
    unsafe {
        libc::close(fd);
    }
    if status.is_none() {
        let mut child = owned.lock().unwrap();
        assert!(child.child.id() > 1);
        let _ = child.child.kill();
        let _ = child.child.wait();
    }
    assert!(
        status.is_some() && settled,
        "leader exit is not settlement while an owned descendant still executes"
    );
}
