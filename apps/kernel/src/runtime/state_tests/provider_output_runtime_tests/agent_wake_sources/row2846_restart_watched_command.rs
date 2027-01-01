// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2846: a command an agent waits for across a kernel restart (hot reload and hard stop
//! separately). Verifies both handed-over PID commands (`adopted_process`) and kernel-owned
//! `argv` commands (`process`):
//! - surviving command (and its own children) outliving hot reload or hard stop wakes the agent
//!   once with the real end and exit code, while unrelated dead-kernel leftovers and mismatched
//!   PID/start_ticks processes are still reaped;
//! - command that exited into an unreaped zombie while the kernel was down still reports its real
//!   exit code;
//! - command that died with the kernel on clean hard stop wakes the agent once with plain wording
//!   that it died because the kernel stopped, or with its real exit code if it had already exited
//!   before shutdown;
//! - a second kernel stop before the pending wake is delivered still yields exactly one wake;
//! - command exiting inside hot reload's `hand_over()` window preserves its real exit code;
//! - command whose PID was reused by another program wakes the agent once by name and never
//!   touches the other program.

use super::super::child_finished::{team_with, Team};
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, Operation};
use crate::runtime::state::adopted_process_wake::{self as adopted, AdoptedDetail, Adoption};
use std::time::{Duration, Instant};

struct KillChildOnDrop(Option<std::process::Child>);

impl Drop for KillChildOnDrop {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_tagged_command(
    script: &str,
    args: &[&std::path::Path],
    run_id: &str,
    owner_marker: &str,
) -> std::process::Child {
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c").arg(script).arg("row2846");
    for arg in args {
        cmd.arg(arg);
    }
    cmd.env("CHARIOX_PROVIDER_RUN_ID", run_id)
        .env(crate::provider::process_owner::OWNER_ENV, owner_marker);
    cmd.spawn().expect("spawn tagged command")
}

/// Returns a `CHARIOX_PROVIDER_OWNER_INSTANCE` marker belonging to this host/boot/pid-ns/home
/// whose owner kernel PID has exited (exactly what a cold restart leaves behind).
fn dead_kernel_owner_marker() -> String {
    let current = crate::provider::process_owner::current_marker()
        .expect("current_marker requires CHARIOX_HOME");
    let (_, rest) = current.split_once(':').expect("pid:rest");
    let (_, scope) = rest.split_once(':').expect("start:scope");
    let mut dead = std::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .expect("spawn dead kernel stand-in");
    let dead_pid = dead.id();
    let _ = dead.wait();
    format!("{dead_pid}:1:{scope}")
}

fn arm_pre_boot_adopted_wake(
    team: &Team,
    id: &str,
    label: &str,
    pid: u32,
    start_ticks: u64,
    command: &str,
) -> AgentWake {
    let now = crate::session::unix_epoch_ms();
    let created = team
        .runtime
        .owned
        .agent_wakes
        .started_at_ms
        .saturating_sub(5_000);
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        adopted::KIND,
        label.into(),
        created,
    );
    wake.id = id.into();
    wake.registration_id = format!("completion-{id}");
    wake.state = "starting".into();
    wake.pid = Some(pid);
    wake.detail = serde_json::to_value(AdoptedDetail {
        pid,
        start_ticks,
        command: command.into(),
        adoption: Adoption::HandedOver,
        provider_wakes: false,
    })
    .unwrap();
    let store = &team.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::ArmWake {
            task: team.task.task_id.clone(),
            prompt: team.task.prompt_id.clone(),
            wake: Box::new(wake.clone()),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::WakeVerified {
            id: wake.id.clone(),
            now: created + 10,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: team.task.task_id.clone(),
            prompt: team.task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: format!("wait for {label}"),
            now,
        })
        .unwrap();
    store.agent_wake(&wake.id).unwrap().unwrap()
}

async fn wait_for_wake_terminal(
    store: &crate::durable_state::DurableKernelStateStore,
    id: &str,
    timeout: Duration,
) -> AgentWake {
    let deadline = Instant::now() + timeout;
    loop {
        let wake = store.agent_wake(id).unwrap().unwrap();
        if !matches!(wake.state.as_str(), "scheduled" | "starting" | "running")
            || Instant::now() >= deadline
        {
            return wake;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn inbox_events_for(
    store: &crate::durable_state::DurableKernelStateStore,
    room: &str,
    agent: &str,
    wake_id: &str,
) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
    store
        .agent_inbox(room, agent, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == wake_id)
        .collect()
}

fn notices_for(runtime: &KernelRuntimeState, room: &str, agent: &str) -> String {
    runtime
        .owned
        .operational_history_store
        .load_session_history_entries(room, Some(agent))
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == crate::history::SessionHistoryEntryKind::Notice)
        .map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n")
}

async fn start_watched_argv_rig(
    label: &str,
    argv: Vec<String>,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    crate::durable_state::DurableKernelStateStore,
    String,
    String,
    AgentWake,
) {
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut app = crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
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
            prompt: format!("{label}-turn"),
            run: Some("run".into()),
            now,
        })
        .unwrap();
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(tokio::sync::Mutex::new(app)),
        32,
    );
    let state = router.runtime_state();
    let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "run",
        room.id().into(),
        Some(agent.id().to_string()),
        "codex".into(),
    );
    let task = store
        .agent_tasks(Some(room.id()), Some(agent.id()))
        .unwrap()
        .remove(0);
    let created = state.owned.agent_wakes.started_at_ms.saturating_sub(5_000);
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &task,
        "process",
        label.into(),
        created,
    );
    wake.command = argv.clone();
    let wake = state
        .start_agent_process(
            wake,
            argv,
            worktree.path().to_path_buf(),
            &task.task_id,
            &task.prompt_id,
            &run,
        )
        .await
        .unwrap();
    store
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: format!("wait for {label}"),
            now,
        })
        .unwrap();
    (
        worktree,
        state,
        store,
        room.id().to_string(),
        agent.id().to_string(),
        wake,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2846_watched_command_across_hot_reload_and_hard_stop() {
    crate::test_support::isolated_env_test!();
    let scratch = crate::test_support::TestTempDir::new("row2846-restart");
    let home = scratch.path().join("chariox-home");
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("CHARIOX_HOME", &home);

    // -----------------------------------------------------------------------
    // Cell 1: Adopted PID + Hot reload (same kernel PID, command outlives swap)
    // -----------------------------------------------------------------------
    {
        let team = team_with("row2846-c1-adopted-hot", None, false).await;
        let gate = scratch.path().join("c1.go");
        let owner = crate::provider::process_owner::current_marker().unwrap();
        let child = KillChildOnDrop(Some(spawn_tagged_command(
            "while [ ! -f \"$1\" ]; do sleep 0.05; done; exit 7",
            &[&gate],
            &team.child_run,
            &owner,
        )));
        let pid = child.0.as_ref().unwrap().id();
        let start = adopted::identity::stat(pid).unwrap().start_ticks;
        let wake = arm_pre_boot_adopted_wake(
            &team,
            "row2846-c1",
            "build-hot-pid",
            pid,
            start,
            "build-hot-pid",
        );

        let now = crate::session::unix_epoch_ms();
        team.runtime.recover_driver_wakes(now).unwrap();
        let reaped = crate::app::stop_processes_left_by_dead_kernels_for_store(
            &team.runtime.owned.durable_state_store,
        );
        std::fs::write(&gate, "go").unwrap();
        let ended = wait_for_wake_terminal(
            &team.runtime.owned.durable_state_store,
            &wake.id,
            Duration::from_secs(10),
        )
        .await;
        let events = inbox_events_for(
            &team.runtime.owned.durable_state_store,
            &team.room,
            &team.child,
            &wake.id,
        );
        assert_eq!(reaped, 0, "Cell 1: live kernel command must not be reaped");
        assert_eq!(ended.state, "exited", "Cell 1: {ended:?}");
        assert_eq!(ended.exit_code, Some(7), "Cell 1: {ended:?}");
        assert_eq!(events.len(), 1, "Cell 1: exactly 1 wake: {events:?}");
        drop(child);
    }

    // -----------------------------------------------------------------------
    // Cell 2: Adopted PID + Hard stop (cold restart, new kernel PID):
    //   - spares the watched command AND its own child subprocess;
    //   - still reaps an unrelated leftover of the dead kernel;
    //   - still reaps a leftover whose PID matches a stale wake with wrong start_ticks.
    // -----------------------------------------------------------------------
    {
        let team = team_with("row2846-c2-adopted-hard", None, false).await;
        let gate = scratch.path().join("c2.go");
        let sub_pid_file = scratch.path().join("c2.sub.pid");
        let dead_owner = dead_kernel_owner_marker();
        let child = KillChildOnDrop(Some(spawn_tagged_command(
            "sleep 60 & echo $! > \"$2\"; while [ ! -f \"$1\" ]; do sleep 0.05; done; kill $! 2>/dev/null || true; wait $! 2>/dev/null || true; exit 7",
            &[&gate, &sub_pid_file],
            &team.child_run,
            &dead_owner,
        )));
        let pid = child.0.as_ref().unwrap().id();
        let start = adopted::identity::stat(pid).unwrap().start_ticks;
        let deadline = Instant::now() + Duration::from_secs(5);
        let sub_pid: u32 = loop {
            if let Some(p) = std::fs::read_to_string(&sub_pid_file)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                break p;
            }
            assert!(Instant::now() < deadline, "Cell 2: child subprocess starts");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let sub_start = adopted::identity::stat(sub_pid).unwrap().start_ticks;

        // Unrelated leftover of the same dead kernel: MUST still be reaped.
        let unrelated = KillChildOnDrop(Some(spawn_tagged_command(
            "exec sleep 60",
            &[],
            &team.child_run,
            &dead_owner,
        )));
        let unrelated_pid = unrelated.0.as_ref().unwrap().id();
        let unrelated_start = adopted::identity::stat(unrelated_pid).unwrap().start_ticks;

        // Leftover whose PID is referenced by another wake with a MISMATCHED start_ticks:
        // MUST still be reaped (never spared on PID alone).
        let mismatched = KillChildOnDrop(Some(spawn_tagged_command(
            "exec sleep 60",
            &[],
            &team.child_run,
            &dead_owner,
        )));
        let mismatched_pid = mismatched.0.as_ref().unwrap().id();
        let mismatched_start = adopted::identity::stat(mismatched_pid).unwrap().start_ticks;

        let wake = arm_pre_boot_adopted_wake(
            &team,
            "row2846-c2",
            "build-hard-pid",
            pid,
            start,
            "build-hard-pid",
        );
        // Save a stale wake pointing at `mismatched_pid` with wrong `start_ticks`.
        let mut stale_wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
            &team.task,
            adopted::KIND,
            "stale-wrong-start".into(),
            wake.created_at_ms,
        );
        stale_wake.id = "row2846-c2-stale".into();
        stale_wake.registration_id = "completion-row2846-c2-stale".into();
        stale_wake.state = "starting".into();
        stale_wake.pid = Some(mismatched_pid);
        stale_wake.detail = serde_json::to_value(AdoptedDetail {
            pid: mismatched_pid,
            start_ticks: mismatched_start.saturating_sub(1),
            command: "old-cmd".into(),
            adoption: Adoption::HandedOver,
            provider_wakes: false,
        })
        .unwrap();
        team.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::ArmWake {
                task: team.task.task_id.clone(),
                prompt: team.task.prompt_id.clone(),
                wake: Box::new(stale_wake),
            })
            .unwrap();

        // Run cold-restart cleanup BEFORE and AFTER recover_driver_wakes (both orders must spare
        // the verified watched command and its child, while reaping unrelated + mismatched!).
        let reaped_before = crate::app::stop_processes_left_by_dead_kernels_for_store(
            &team.runtime.owned.durable_state_store,
        );
        assert!(
            reaped_before >= 2,
            "Cell 2: unrelated and mismatched leftovers must still be reaped (got {reaped_before})"
        );
        let reap_deadline = Instant::now() + Duration::from_secs(5);
        while (adopted::identity::running(unrelated_pid, unrelated_start)
            || adopted::identity::running(mismatched_pid, mismatched_start))
            && Instant::now() < reap_deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !adopted::identity::running(unrelated_pid, unrelated_start),
            "Cell 2: unrelated dead-kernel leftover must be reaped"
        );
        assert!(
            !adopted::identity::running(mismatched_pid, mismatched_start),
            "Cell 2: PID with mismatched start_ticks must be reaped"
        );
        assert!(
            adopted::identity::running(pid, start),
            "Cell 2: watched command matching PID+start_ticks must survive cold restart"
        );
        assert!(
            adopted::identity::running(sub_pid, sub_start),
            "Cell 2: watched command's own child must survive cold restart"
        );

        let now = crate::session::unix_epoch_ms();
        team.runtime.recover_driver_wakes(now).unwrap();
        let reaped_after = crate::app::stop_processes_left_by_dead_kernels_for_store(
            &team.runtime.owned.durable_state_store,
        );
        assert_eq!(reaped_after, 0, "Cell 2: second sweep must reap nothing");

        std::fs::write(&gate, "go").unwrap();
        let ended = wait_for_wake_terminal(
            &team.runtime.owned.durable_state_store,
            &wake.id,
            Duration::from_secs(10),
        )
        .await;
        let events = inbox_events_for(
            &team.runtime.owned.durable_state_store,
            &team.room,
            &team.child,
            &wake.id,
        );
        assert_eq!(ended.state, "exited", "Cell 2: {ended:?}");
        assert_eq!(ended.exit_code, Some(7), "Cell 2: {ended:?}");
        assert_eq!(events.len(), 1, "Cell 2: exactly 1 wake: {events:?}");
        drop(unrelated);
        drop(mismatched);
        drop(child);
    }

    // -----------------------------------------------------------------------
    // Cell 3: Adopted PID exited into unreaped zombie while kernel was down
    // -----------------------------------------------------------------------
    {
        let team = team_with("row2846-c3-adopted-zombie", None, false).await;
        let owner = crate::provider::process_owner::current_marker().unwrap();
        let child = KillChildOnDrop(Some(spawn_tagged_command(
            "exit 7",
            &[],
            &team.child_run,
            &owner,
        )));
        let pid = child.0.as_ref().unwrap().id();
        let start = adopted::identity::stat(pid).unwrap().start_ticks;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !adopted::identity::stat(pid).is_some_and(|s| s.ended && s.start_ticks == start) {
            assert!(Instant::now() < deadline, "Cell 3: child becomes zombie");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let wake = arm_pre_boot_adopted_wake(
            &team,
            "row2846-c3",
            "build-zombie-pid",
            pid,
            start,
            "build-zombie-pid",
        );

        let now = crate::session::unix_epoch_ms();
        team.runtime.recover_driver_wakes(now).unwrap();
        let ended = wait_for_wake_terminal(
            &team.runtime.owned.durable_state_store,
            &wake.id,
            Duration::from_secs(5),
        )
        .await;
        let events = inbox_events_for(
            &team.runtime.owned.durable_state_store,
            &team.room,
            &team.child,
            &wake.id,
        );
        assert_eq!(ended.state, "exited", "Cell 3: {ended:?}");
        assert_eq!(ended.exit_code, Some(7), "Cell 3: {ended:?}");
        assert_eq!(events.len(), 1, "Cell 3: exactly 1 wake: {events:?}");
        drop(child);
    }

    // -----------------------------------------------------------------------
    // Cell 4: Adopted PID reused by another program
    // -----------------------------------------------------------------------
    {
        let team = team_with("row2846-c4-adopted-reused", None, false).await;
        let stranger = KillChildOnDrop(Some(
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap(),
        ));
        let pid = stranger.0.as_ref().unwrap().id();
        let stranger_start = adopted::identity::stat(pid).unwrap().start_ticks;
        let wake = arm_pre_boot_adopted_wake(
            &team,
            "row2846-c4",
            "build-reused-pid",
            pid,
            stranger_start.saturating_sub(1),
            "build-reused-pid",
        );

        let now = crate::session::unix_epoch_ms();
        team.runtime.recover_driver_wakes(now).unwrap();
        let ended = wait_for_wake_terminal(
            &team.runtime.owned.durable_state_store,
            &wake.id,
            Duration::from_secs(5),
        )
        .await;
        let events = inbox_events_for(
            &team.runtime.owned.durable_state_store,
            &team.room,
            &team.child,
            &wake.id,
        );
        let notice = notices_for(&team.runtime, &team.room, &team.child);
        assert_eq!(ended.state, "lost", "Cell 4: {ended:?}");
        assert_eq!(events.len(), 1, "Cell 4: exactly 1 wake: {events:?}");
        assert!(
            adopted::identity::running(pid, stranger_start),
            "Cell 4: stranger process must stay untouched"
        );
        assert!(
            notice.contains("build-reused-pid"),
            "Cell 4: notice names the wake: {notice:?}"
        );
        drop(stranger);
    }

    // -----------------------------------------------------------------------
    // Cell 5a + 5b: argv watched process + clean hard stop (command killed by kernel stop)
    //   - 5a: wakes once with plain wording that it died because the kernel stopped;
    //   - 5b: a second kernel stop before delivery still leaves exactly one wake.
    // -----------------------------------------------------------------------
    {
        let (_wt, state, store, room, agent, wake) =
            start_watched_argv_rig("build-argv-hard", vec!["sleep".into(), "60".into()]).await;

        state.shutdown_watched_processes().await;
        // Boot 2: fresh live map, runs restart recovery.
        state.owned.agent_wakes.processes.live_clear_for_test();
        state.owned.agent_wakes.processes.clear_stopping_for_test();
        state
            .recover_lost_agent_processes(crate::session::unix_epoch_ms())
            .unwrap();

        let events = inbox_events_for(&store, &room, &agent, &wake.id);
        assert_eq!(events.len(), 1, "Cell 5a: exactly 1 wake: {events:?}");
        let tail = events[0].payload["public_answer"]["output_tail"]
            .as_str()
            .unwrap_or_default();
        assert!(
            tail.contains("died because the kernel stopped"),
            "Cell 5a: must plainly say it died because the kernel stopped: {tail:?}"
        );
        assert!(
            !tail.contains("most likely ended while the kernel was down"),
            "Cell 5a: must not falsely say it ended while the kernel was down: {tail:?}"
        );
        let notice = notices_for(&state, &room, &agent);
        assert!(
            notice.contains("died because the kernel stopped"),
            "Cell 5a: room notice must say it died because the kernel stopped: {notice:?}"
        );

        // Cell 5b (Condition 4): Kernel stops AGAIN before the pending inbox wake is delivered,
        // then boots a third time -> still exactly ONE wake!
        assert_eq!(
            events[0].state, "pending",
            "Cell 5b: wake still undelivered"
        );
        state.shutdown_watched_processes().await;
        state.owned.agent_wakes.processes.live_clear_for_test();
        state.owned.agent_wakes.processes.clear_stopping_for_test();
        state
            .recover_lost_agent_processes(crate::session::unix_epoch_ms())
            .unwrap();
        let events_after_second_stop = inbox_events_for(&store, &room, &agent, &wake.id);
        assert_eq!(
            events_after_second_stop.len(),
            1,
            "Cell 5b: second stop before delivery must not duplicate wake: {events_after_second_stop:?}"
        );
        assert_eq!(events_after_second_stop[0].sequence, events[0].sequence);
    }

    // -----------------------------------------------------------------------
    // Cell 5c (Condition 2): argv watched process that ALREADY exited before clean hard stop
    //   keeps its real exit code (7) instead of "died because the kernel stopped".
    // -----------------------------------------------------------------------
    {
        let gate = scratch.path().join("c5c.go");
        let argv = vec![
            "sh".into(),
            "-c".into(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done; echo DONE_C5C; exit 7".into(),
            "c5c".into(),
            gate.to_str().unwrap().into(),
        ];
        let (_wt, state, store, room, agent, wake) =
            start_watched_argv_rig("build-argv-exited-before-stop", argv).await;
        // Suppress async signal delivery (simulating exit racing shutdown), let child exit 7.
        state
            .owned
            .agent_wakes
            .processes
            .stopping
            .store(true, Ordering::Release);
        std::fs::write(&gate, "go").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let reaped = state
                .owned
                .agent_wakes
                .processes
                .live
                .lock()
                .unwrap()
                .get(&wake.id)
                .is_some_and(|c| c.lock().unwrap().settled_exit.is_some());
            if reaped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        state.shutdown_watched_processes().await;
        state.owned.agent_wakes.processes.live_clear_for_test();
        state.owned.agent_wakes.processes.clear_stopping_for_test();
        state
            .recover_lost_agent_processes(crate::session::unix_epoch_ms())
            .unwrap();

        let ended = store.agent_wake(&wake.id).unwrap().unwrap();
        let events = inbox_events_for(&store, &room, &agent, &wake.id);
        assert_eq!(ended.state, "exited", "Cell 5c: {ended:?}");
        assert_eq!(ended.exit_code, Some(7), "Cell 5c: {ended:?}");
        assert_eq!(events.len(), 1, "Cell 5c: exactly 1 wake: {events:?}");
    }

    // -----------------------------------------------------------------------
    // Cell 6: argv watched process exiting inside hot reload's hand_over() window
    // -----------------------------------------------------------------------
    {
        let gate = scratch.path().join("c6.go");
        let argv = vec![
            "sh".into(),
            "-c".into(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done; echo DONE_C6; exit 7".into(),
            "c6".into(),
            gate.to_str().unwrap().into(),
        ];
        let (_wt, state, store, room, agent, wake) =
            start_watched_argv_rig("build-argv-hr-exit", argv).await;
        state
            .owned
            .agent_wakes
            .processes
            .stopping
            .store(true, Ordering::Release);
        std::fs::write(&gate, "go").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let reaped = state
                .owned
                .agent_wakes
                .processes
                .live
                .lock()
                .unwrap()
                .get(&wake.id)
                .is_some_and(|c| c.lock().unwrap().status.is_some());
            if reaped {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let transfers = state.hand_over_watched_processes().await;
        let handed: Vec<_> = transfers.into_iter().map(|t| t.handover).collect();
        state.owned.agent_wakes.processes.live_clear_for_test();
        state.owned.agent_wakes.processes.clear_stopping_for_test();
        state
            .adopt_watched_processes(handed, crate::session::unix_epoch_ms())
            .unwrap();
        state
            .recover_lost_agent_processes(crate::session::unix_epoch_ms())
            .unwrap();
        let ended = wait_for_wake_terminal(&store, &wake.id, Duration::from_secs(5)).await;
        let events = inbox_events_for(&store, &room, &agent, &wake.id);
        assert_eq!(ended.state, "exited", "Cell 6: {ended:?}");
        assert_eq!(ended.exit_code, Some(7), "Cell 6: {ended:?}");
        assert_eq!(events.len(), 1, "Cell 6: exactly 1 wake: {events:?}");
    }
}
