// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 900: one runaway provider took a 125 GB host down because nothing
//! limited the memory of agent work. Every provider run starts under the
//! kernel's limit for all of it, and a provider the memory controller ended
//! at that limit ends its turn saying so.
use super::*;

/// A delegated cgroup parent in a temp dir: the kernel's `runs` and its
/// runs' cgroups are made there, so their files can be read.
fn delegated_cgroup_parent() -> (
    crate::test_support::TestTempDir,
    crate::runtime::process_resources::DelegatedParentTestGuard,
) {
    let dir = crate::test_support::TestTempDir::new("agent-memory-limit-cgroup");
    std::fs::write(dir.path().join("cgroup.subtree_control"), "memory\n").unwrap();
    let guard = crate::runtime::process_resources::override_delegated_parent_for_test(
        dir.path().to_path_buf(),
    );
    (dir, guard)
}

struct Launched {
    app: DaemonApp,
    session: String,
    agent: String,
    attachment: String,
    run: crate::provider::RuntimeProviderRun,
    runs: std::path::PathBuf,
}

/// A dev-stub agent's provider run, started the way every PTY provider is.
fn launch_dev_stub(
    worktree: &crate::test_support::TestWorktree,
    parent: &std::path::Path,
) -> Launched {
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_model("default"),
        )
        .expect("test agent should spawn");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-memory-limit",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    app.update_provider_run_projection(run.clone());
    Launched {
        session: session.id().to_string(),
        agent: agent.id().to_string(),
        attachment: attachment.id().to_string(),
        run,
        runs: parent.join(format!("chariox-{}/runs", std::process::id())),
        app,
    }
}

/// The one unit (the agent's) under `runs`, with the run's cgroup in it.
fn agent_unit(runs: &std::path::Path) -> std::path::PathBuf {
    let units = std::fs::read_dir(runs)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    assert_eq!(units.len(), 1, "one agent, one unit: {units:?}");
    let unit = units[0].clone();
    assert!(
        std::fs::read_dir(&unit)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("process-")),
        "the provider run has no cgroup of its own under its unit"
    );
    unit
}

fn machine_memory() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|value| value.split_whitespace().next()?.parse::<u64>().ok())
        .expect("MemTotal")
        * 1024
}

fn kill_provider(launched: &mut Launched) {
    let pid = launched
        .app
        .pty()
        .process_id(launched.run.id())
        .unwrap()
        .expect("the provider process runs");
    // SAFETY: the positive PID of the provider process this test started.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !launched
        .app
        .pty_mut()
        .poll_process_state(launched.run.id())
        .is_ok_and(|state| state.is_exited())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the provider process did not end"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_provider_run_starts_under_the_kernels_memory_limit_for_agent_work() {
    crate::test_support::isolated_env_test!();
    let (parent, _guard) = delegated_cgroup_parent();
    let worktree = crate::test_support::TestWorktree::new("agent-memory-limit");
    let mut launched = launch_dev_stub(&worktree, parent.path());
    agent_unit(&launched.runs);
    let limit = std::fs::read_to_string(launched.runs.join("memory.max"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    kill_provider(&mut launched);
    launched
        .app
        .pty_mut()
        .remove_process_retrying(launched.run.id())
        .expect("the provider process is removed");
    let limit = limit.expect("agent work has no memory limit: runs/memory.max is not set");
    // The machine less the kernel's own memory and the OS reserve.
    assert!(
        limit > 0 && limit <= machine_memory() - 512 * 1024 * 1024,
        "agent work's limit {limit} leaves the kernel and the OS nothing of {}",
        machine_memory()
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_provider_the_memory_controller_killed_ends_its_turn_naming_the_limit() {
    crate::test_support::isolated_env_test!();
    let (parent, _guard) = delegated_cgroup_parent();
    let worktree = crate::test_support::TestWorktree::new("agent-memory-oom");
    let mut launched = launch_dev_stub(&worktree, parent.path());
    let unit = agent_unit(&launched.runs);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = launched
        .app
        .submit_prompt(
            &launched.session,
            &launched.attachment,
            Some(&launched.agent),
            "grow\n",
            Vec::new(),
        )
        .expect("prompt should submit")
    else {
        panic!("the prompt should start at once");
    };
    launched
        .app
        .mark_active_prompt_delivery(
            &launched.session,
            &launched.agent,
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(launched.run.id().to_string()),
            None,
        )
        .expect("prompt should be delivered");
    crate::transport::flow_control::note_prompt_started(&mut launched.app, launched.run.id());
    // What the host's memory controller does at the limit: it counts the kill
    // in the agent's unit and ends the process with SIGKILL.
    std::fs::write(unit.join("memory.events"), "oom 1\noom_kill 1\n").unwrap();
    kill_provider(&mut launched);
    let (session, agent, run) = (
        launched.session.clone(),
        launched.agent.clone(),
        launched.run.id().to_string(),
    );
    let app = Arc::new(Mutex::new(launched.app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .reconcile_provider_run_exit(&session, &run)
        .await
        .expect("the provider's exit settles");
    let session_state = runtime
        .owned
        .session_snapshot(&session)
        .expect("session snapshot");
    assert!(
        session_state.active_prompt_for_agent(&agent).is_none(),
        "the turn stayed open after its provider was killed"
    );
    let termination = runtime
        .agent_activity_for_session(&session_state)
        .get(&agent)
        .and_then(|activity| activity.last_completed_turn.as_ref())
        .and_then(|turn| turn.provider_termination.clone())
        .expect("the ended turn keeps how its provider ended");
    assert_eq!(
        termination.category,
        crate::provider::ProviderRunTerminationCategory::MemoryLimit,
        "{termination:?}"
    );
    let limit = std::fs::read_to_string(launched.runs.join("memory.max")).unwrap();
    let gib = format!(
        "{:.1} GiB memory limit",
        limit.trim().parse::<u64>().unwrap() as f64 / (1u64 << 30) as f64
    );
    assert!(
        termination.reason.starts_with("out of memory: ") && termination.reason.contains(&gib),
        "{}",
        termination.reason
    );
    let notice = termination.failure.expect("a typed outcome").notice();
    assert!(
        notice.starts_with("Out of memory: ")
            && notice.contains(&gib)
            && notice.contains("use less memory at once")
            && notice.ends_with("Send the request again."),
        "{notice}"
    );
}

struct ResetResourceProtectionOnDrop;

impl Drop for ResetResourceProtectionOnDrop {
    fn drop(&mut self) {
        crate::runtime::process_resources::configure(crate::config::ResourceProtection::default());
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn disabling_memory_protection_clears_runs_memory_max_and_reenabling_restores_it() {
    crate::test_support::isolated_env_test!();
    let _reset = ResetResourceProtectionOnDrop;
    let (parent, _guard) = delegated_cgroup_parent();
    let worktree = crate::test_support::TestWorktree::new("agent-memory-limit-toggle");
    let mut launched = launch_dev_stub(&worktree, parent.path());
    agent_unit(&launched.runs);

    let initial: u64 = std::fs::read_to_string(launched.runs.join("memory.max"))
        .unwrap()
        .trim()
        .parse()
        .expect("runs/memory.max starts bounded by default");
    assert!(initial > 0 && initial <= machine_memory() - 512 * 1024 * 1024);

    // Turning memory protection off clears runs/memory.max immediately while the run is live.
    launched
        .app
        .set_user_config_value("kernel.resource_protection.memory", "false")
        .expect("disabling memory protection should succeed");
    assert_eq!(
        std::fs::read_to_string(launched.runs.join("memory.max"))
            .unwrap()
            .trim(),
        "max",
        "memory protection off must clear runs/memory.max to max"
    );

    // Turning memory protection back on restores the bounded limit.
    launched
        .app
        .set_user_config_value("kernel.resource_protection.memory", "true")
        .expect("re-enabling memory protection should succeed");
    let restored: u64 = std::fs::read_to_string(launched.runs.join("memory.max"))
        .unwrap()
        .trim()
        .parse()
        .expect("re-enabling memory protection must restore a numeric runs/memory.max");
    assert!(restored > 0 && restored <= machine_memory() - 512 * 1024 * 1024);

    // After the provider exits and the live Budget drops, toggling still updates runs/memory.max.
    kill_provider(&mut launched);
    launched
        .app
        .pty_mut()
        .remove_process_retrying(launched.run.id())
        .expect("the provider process is removed");

    launched
        .app
        .set_user_config_value("kernel.resource_protection.memory", "false")
        .expect("disabling memory protection after exit should succeed");
    assert_eq!(
        std::fs::read_to_string(launched.runs.join("memory.max"))
            .unwrap()
            .trim(),
        "max",
        "memory protection off must clear runs/memory.max even between runs"
    );

    launched
        .app
        .unset_user_config_value("kernel.resource_protection.memory")
        .expect("unsetting memory protection should restore default true");
    let after_unset: u64 = std::fs::read_to_string(launched.runs.join("memory.max"))
        .unwrap()
        .trim()
        .parse()
        .expect("unsetting memory protection must restore a numeric runs/memory.max");
    assert!(after_unset > 0 && after_unset <= machine_memory() - 512 * 1024 * 1024);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_provider_run_starts_unbounded_when_memory_protection_is_disabled() {
    crate::test_support::isolated_env_test!();
    let _reset = ResetResourceProtectionOnDrop;
    let (parent, _guard) = delegated_cgroup_parent();
    let worktree = crate::test_support::TestWorktree::new("agent-memory-limit-start-off");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    app.set_user_config_value("kernel.resource_protection.memory", "false")
        .expect("disabling memory protection before launch should succeed");

    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_model("default"),
        )
        .expect("test agent should spawn");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    let runs = parent
        .path()
        .join(format!("chariox-{}/runs", std::process::id()));
    agent_unit(&runs);

    assert_eq!(
        std::fs::read_to_string(runs.join("memory.max"))
            .unwrap()
            .trim(),
        "max",
        "a provider launched while memory protection is off must leave runs/memory.max set to max"
    );

    let pid = app
        .pty()
        .process_id(run.id())
        .unwrap()
        .expect("the provider process runs");
    // SAFETY: the positive PID of the provider process this test started.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !app
        .pty_mut()
        .poll_process_state(run.id())
        .is_ok_and(|state| state.is_exited())
    {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.pty_mut()
        .remove_process_retrying(run.id())
        .expect("the provider process is removed");
}
