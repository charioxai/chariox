// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 868: the kernel tracks an agent's long work whichever way the agent chose to wait.
//! Path 2: the agent hands over the PID of a command its shell started; path 3: it declares a
//! wait the kernel cannot see; path 4: the turn-end net finds a command still below the
//! provider's shell tool. The person's cancel stops the command, and a provider that wakes the
//! agent itself is never doubled by the kernel's wake.
//!
//! RED on main: every cell (no `pid` hand-over, no declared wait, the net skipped commands below
//! the provider, an adopted command's end carried no exit code and a cancel never stopped it).
use super::super::child_finished::{team_with, Team};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::durable_state::agent_lifecycle::AgentWake;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::runtime::state::adopted_process_wake::{self as adopted, Adoption};

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn wakes(team: &Team) -> Vec<AgentWake> {
    team.runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&team.room), Some(&team.child))
        .unwrap()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run(team: &Team) -> crate::provider::RuntimeProviderRun {
    team.runtime
        .owned
        .provider_store
        .get_run(&team.child_run)
        .unwrap()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
/// A command of the agent's run, still the test's child so its zombie keeps its exit status.
fn command_of_run(team: &Team, script: &str) -> std::process::Child {
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg(script)
        .env("CHARIOX_PROVIDER_RUN_ID", &team.child_run);
    match crate::provider::process_owner::current_marker() {
        Some(owner) => {
            cmd.env(crate::provider::process_owner::OWNER_ENV, owner);
        }
        None => {
            cmd.env_remove(crate::provider::process_owner::OWNER_ENV);
        }
    }
    cmd.spawn().expect("sh starts")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn until_ended(team: &Team, wake: &str) -> AgentWake {
    let store = &team.runtime.owned.durable_state_store;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let current = store.agent_wake(wake).unwrap().unwrap();
        if !matches!(current.state.as_str(), "scheduled" | "starting" | "running")
            || std::time::Instant::now() > deadline
        {
            return current;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn ended_payload(team: &Team, wake: &str) -> serde_json::Value {
    team.runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == wake)
        .map(|event| event.payload)
        .unwrap_or_default()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_2_a_handed_over_pid_shows_waiting_and_wakes_with_its_exit_code() {
    let team = team_with("row868-handover", None, false).await;
    let mut command = command_of_run(&team, "sleep 1; exit 4");
    let answer = team
        .runtime
        .adopt_handed_over_process(
            &team.task,
            &run(&team),
            command.id(),
            "the test suite".into(),
        )
        .expect("the agent's own command is accepted");
    let wake = answer["wake_id"].as_str().unwrap().to_string();
    let armed = team
        .runtime
        .owned
        .durable_state_store
        .agent_wake(&wake)
        .unwrap()
        .unwrap();
    assert_eq!(
        armed.label, "the test suite",
        "path 2: the wait shows its description"
    );
    assert!(
        matches!(armed.state.as_str(), "starting" | "running"),
        "path 2: the agent is waiting on it: {armed:?}"
    );
    let detail = adopted::AdoptedProcessDriver::detail(&armed).unwrap();
    assert_eq!(detail.adoption, Adoption::HandedOver);

    let ended = until_ended(&team, &wake).await;
    assert!(
        !matches!(ended.state.as_str(), "starting" | "running"),
        "path 2: the command's end ends the wait: {ended:?}"
    );
    assert_eq!(
        ended.exit_code,
        Some(4),
        "path 2: the wake records the exit code"
    );
    let payload = ended_payload(&team, &wake);
    assert!(
        payload.to_string().contains("\"exit_code\":4"),
        "path 2: the agent is woken with the exit code: {payload}"
    );
    let _ = command.wait();
}

/// The command's parent leaves no zombie behind, so nobody can read how the command ended. It failed
/// here, and the agent must not be told that it succeeded.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_whose_exit_code_nobody_can_read_ends_with_an_unknown_result() {
    let team = team_with("row1699-unknown-exit", None, false).await;
    let scratch = crate::test_support::TestWorktree::new("row1699-unknown-exit-pid");
    let pid_file = scratch.path().join("command.pid");
    let mut parent = command_of_run(
        &team,
        &format!(
            r#"exec python3 -c '
import signal, subprocess, time
signal.signal(signal.SIGCHLD, signal.SIG_IGN)
command = subprocess.Popen(["sh", "-c", "sleep 2; exit 3"])
open({:?}, "w").write(str(command.pid))
time.sleep(60)
'"#,
            pid_file.display().to_string()
        ),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let pid = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.parse::<u32>().ok())
        {
            break pid;
        }
        assert!(std::time::Instant::now() < deadline, "the command starts");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let answer = team
        .runtime
        .adopt_handed_over_process(&team.task, &run(&team), pid, "the test suite".into())
        .expect("a command below the agent's own is accepted");
    let ended = until_ended(&team, answer["wake_id"].as_str().unwrap()).await;
    let _ = parent.kill();
    let _ = parent.wait();

    assert_eq!((ended.state.as_str(), ended.exit_code), ("exited", None));
    assert!(
        ended.summary.ends_with("ended, result unknown"),
        "{ended:?}"
    );
    let event = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == ended.id)
        .expect("its end is in the agent's inbox");
    assert_eq!(
        crate::runtime::state::agent_inbox_wake_text::event_label(&event),
        "ended, result unknown"
    );
    let payload = event.payload;
    assert_eq!(payload["success"], false, "{payload}");
    let result = &payload["public_answer"];
    assert_eq!(result["end"], "unknown", "{payload}");
    assert_eq!(result["exit_code"], serde_json::Value::Null, "{payload}");
    assert!(
        result["note"]
            .as_str()
            .is_some_and(|note| note.contains("read the output")),
        "{payload}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_2_a_pid_outside_the_agents_tree_is_refused_with_what_to_do() {
    let team = team_with("row868-handover-refused", None, false).await;
    let mut stranger = std::process::Command::new("sleep")
        .arg("30")
        .env_remove("CHARIOX_PROVIDER_RUN_ID")
        .spawn()
        .unwrap();
    for pid in [1, stranger.id()] {
        let error = team
            .runtime
            .adopt_handed_over_process(&team.task, &run(&team), pid, "x".into())
            .expect_err("a PID that is not the agent's is refused");
        assert!(
            error.to_string().contains("echo $!"),
            "the refusal says what to hand over instead: {error}"
        );
    }
    assert!(
        wakes(&team).is_empty(),
        "nothing was armed: {:?}",
        wakes(&team)
    );
    let _ = stranger.kill();
    let _ = stranger.wait();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_cancel_stops_a_handed_over_command_and_tells_the_agent() {
    let team = team_with("row868-cancel", None, false).await;
    let mut command = command_of_run(&team, "sleep 60");
    let answer = team
        .runtime
        .adopt_handed_over_process(&team.task, &run(&team), command.id(), "the build".into())
        .unwrap();
    let wake_id = answer["wake_id"].as_str().unwrap().to_string();
    let wake = team
        .runtime
        .owned
        .durable_state_store
        .agent_wake(&wake_id)
        .unwrap()
        .unwrap();
    assert!(
        team.runtime
            .adopted_process_wake_driver
            .as_ref()
            .unwrap()
            .stop_command(&wake),
        "the command was running and is asked to stop"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        if let Some(status) = command.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(status.is_some(), "the person's cancel stopped the command");
}

/// The person's cancel keeps its hold on the command's tree through the TERM grace: a command that
/// ends on TERM leaves a child that ignores it re-parented, and the KILL still reaches that child.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_cancel_kills_a_child_the_command_left_behind_on_term() {
    use crate::runtime::state::adopted_process_wake::identity;
    let team = team_with("row868-cancel-grace", None, false).await;
    let scratch = crate::test_support::TestWorktree::new("row868-cancel-grace-pid");
    let pid_file = scratch.path().join("child.pid");
    let mut command = command_of_run(
        &team,
        &format!(
            "trap 'exit 0' TERM; sh -c 'trap \"\" TERM; echo $$ > {}; exec sleep 60' & wait",
            pid_file.display()
        ),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let child = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the command started its child"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    // The child is `sleep` once it has exec'd.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !identity::arguments(child)
        .first()
        .is_some_and(|program| program == "sleep")
    {
        assert!(std::time::Instant::now() < deadline, "the child runs sleep");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let child_start = identity::stat(child).unwrap().start_ticks;
    let answer = team
        .runtime
        .adopt_handed_over_process(&team.task, &run(&team), command.id(), "the build".into())
        .unwrap();
    let wake = team
        .runtime
        .owned
        .durable_state_store
        .agent_wake(answer["wake_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert!(team
        .runtime
        .adopted_process_wake_driver
        .as_ref()
        .unwrap()
        .stop_command(&wake));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while identity::running(child, child_start) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let survived = identity::running(child, child_start);
    identity::signal(child, child_start, libc::SIGKILL);
    let _ = command.wait();
    assert!(
        !survived,
        "the KILL after the grace reached the child the command left behind"
    );
}

#[tokio::test]
async fn path_3_a_declared_wait_ends_when_the_next_turn_starts_and_holds_no_message() {
    let team = team_with("row868-declared", None, false).await;
    let now = crate::session::unix_epoch_ms();
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        "review from Bob".into(),
        now,
    );
    wake.state = "scheduled".into();
    wake.next_due_ms = Some(now + 120_000);
    wake.detail = serde_json::json!({"declared": true});
    team.runtime
        .owned
        .arm_wake_source(&team.task, &wake)
        .unwrap();

    // The turn that declared it does not end it.
    team.runtime
        .end_waits_at_turn_start(&team.room, &team.child, Some(&team.task.prompt_id));
    let store = &team.runtime.owned.durable_state_store;
    assert_eq!(
        store.agent_wake(&wake.id).unwrap().unwrap().state,
        "scheduled"
    );

    // Any later turn does, without a wake of its own.
    team.runtime
        .end_waits_at_turn_start(&team.room, &team.child, Some("a-later-prompt"));
    let ended = store.agent_wake(&wake.id).unwrap().unwrap();
    assert_eq!(
        ended.state, "cancelled",
        "path 3: the next turn ended the wait"
    );
    assert!(
        store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap()
            .iter()
            .filter(|event| event.source_id == wake.id)
            .all(|event| event.state == "handled"),
        "path 3: ending it starts no turn"
    );
}

#[tokio::test]
async fn row868_stated_wait_backstop_ends_when_next_turn_starts_and_preserves_ordinary_timers() {
    let team = team_with("row868-backstop-clear", None, false).await;
    let now = crate::session::unix_epoch_ms();
    let store = &team.runtime.owned.durable_state_store;

    let mut backstop = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        format!(
            "{}: Awaiting the process exit code",
            crate::runtime::state::stranded_agent::BACKSTOP_LABEL
        ),
        now,
    );
    backstop.state = "scheduled".into();
    backstop.next_due_ms = Some(now + 120_000);
    backstop.detail = serde_json::json!({"kernel_origin": "stated_wait_backstop"});
    team.runtime
        .owned
        .arm_wake_source(&team.task, &backstop)
        .unwrap();

    // An ordinary caller timer whose label happens to start with BACKSTOP_LABEL must survive.
    let mut ordinary = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        format!(
            "{}: caller timer",
            crate::runtime::state::stranded_agent::BACKSTOP_LABEL
        ),
        now,
    );
    ordinary.state = "scheduled".into();
    ordinary.next_due_ms = Some(now + 120_000);
    team.runtime
        .owned
        .arm_wake_source(&team.task, &ordinary)
        .unwrap();

    // The turn that armed the backstop does not clear it.
    team.runtime
        .end_waits_at_turn_start(&team.room, &team.child, Some(&team.task.prompt_id));
    assert_eq!(
        store.agent_wake(&backstop.id).unwrap().unwrap().state,
        "scheduled"
    );
    assert_eq!(
        store.agent_wake(&ordinary.id).unwrap().unwrap().state,
        "scheduled"
    );

    // Any later kernel-started turn clears the earlier stated-wait backstop without waking,
    // while keeping ordinary caller timers scheduled.
    team.runtime.start_active_turn_with_trace_id(
        &team.room,
        &team.child,
        "a-later-prompt",
        &team.child_run,
        "trace-row868-later-turn",
    );
    assert_eq!(
        store.agent_wake(&backstop.id).unwrap().unwrap().state,
        "cancelled",
        "later kernel turn must clear earlier stated_wait_backstop timer"
    );
    assert_eq!(
        store.agent_wake(&ordinary.id).unwrap().unwrap().state,
        "scheduled",
        "ordinary caller timer must remain scheduled when a later turn starts"
    );
    assert!(
        store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap()
            .iter()
            .filter(|event| event.source_id == backstop.id)
            .all(|event| event.state == "handled"),
        "clearing stated_wait_backstop starts no turn"
    );

    // A provider-started turn (prompt: None) also clears a stated-wait backstop while
    // preserving ordinary caller timers.
    let mut provider_turn_backstop = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        "timer",
        format!(
            "{}: Waiting for provider callback",
            crate::runtime::state::stranded_agent::BACKSTOP_LABEL
        ),
        now,
    );
    provider_turn_backstop.state = "scheduled".into();
    provider_turn_backstop.next_due_ms = Some(now + 120_000);
    provider_turn_backstop.detail = serde_json::json!({"kernel_origin": "stated_wait_backstop"});
    team.runtime
        .owned
        .arm_wake_source(&team.task, &provider_turn_backstop)
        .unwrap();

    team.runtime
        .end_waits_at_turn_start(&team.room, &team.child, None);
    assert_eq!(
        store
            .agent_wake(&provider_turn_backstop.id)
            .unwrap()
            .unwrap()
            .state,
        "cancelled",
        "provider-started turn must clear earlier stated_wait_backstop timer"
    );
    assert_eq!(
        store.agent_wake(&ordinary.id).unwrap().unwrap().state,
        "scheduled",
        "ordinary caller timer must remain scheduled on provider-started turn"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_4_a_command_below_the_providers_shell_is_adopted_and_its_servers_are_not() {
    let team = team_with("row868-net", None, false).await;
    // A stand-in provider: below it a Claude command shell (it sources the shell snapshot) and an
    // MCP server of the provider's own.
    let mut provider = command_of_run(
        &team,
        "sh -c 'sleep 60; :' /x/shell-snapshots/snapshot-bash-1.sh & sleep 60 & wait",
    );
    let provider_pid = provider.id();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let found = adopted::left_running(
        &team.child_run,
        crate::provider::process_owner::current_marker().as_deref(),
        "claude",
        &std::collections::BTreeSet::from([provider_pid]),
        &Default::default(),
    );
    let below: Vec<_> = found
        .iter()
        .filter(|background| background.adoption == Adoption::BelowProvider)
        .collect();
    assert_eq!(
        below.len(),
        1,
        "path 4: only the command shell is the agent's, the server is the provider's: {found:?}"
    );
    assert!(
        below[0].provider_wakes,
        "Claude wakes the agent for its own background tasks"
    );
    // Live finding (drill, 12-02): the kernel did not track the drill's provider process. The
    // kernel's own child that carries the run's marker is the provider all the same.
    let untracked = adopted::left_running(
        &team.child_run,
        crate::provider::process_owner::current_marker().as_deref(),
        "claude",
        &Default::default(),
        &Default::default(),
    );
    assert_eq!(
        untracked
            .iter()
            .filter(|background| background.adoption == Adoption::BelowProvider)
            .map(|background| background.pid)
            .collect::<Vec<_>>(),
        vec![below[0].pid],
        "path 4: an untracked provider's command shell is adopted all the same: {untracked:?}"
    );
    assert!(
        !untracked
            .iter()
            .any(|background| background.pid == provider_pid),
        "the provider process itself is never adopted"
    );
    // The stand-in's command shell and server outlive it: end the whole tree, by identity.
    let start = crate::runtime::state::adopted_process_wake::identity::stat(provider_pid)
        .unwrap()
        .start_ticks;
    crate::runtime::state::adopted_process_wake::identity::signal_tree(
        provider_pid,
        start,
        libc::SIGKILL,
    );
    let _ = provider.wait();
}

/// Live finding (drill 12-02, WC-2 and WC-4): `nohup sh -c 'sleep 300' &` left `sh` and its
/// `sleep` behind, and the net made each a wait; the person's cancel stopped both, and the
/// child's own "end" then started a turn. A left-behind tree is one wait, and nothing below a
/// command a wake covers is a wait of its own.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_4_a_left_behind_tree_is_one_wait_and_a_covered_commands_children_are_none() {
    let team = team_with("row868-net-tree", None, false).await;
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("nohup sh -c 'sleep 60; :' >/dev/null 2>&1 & echo $!")
        .env("CHARIOX_PROVIDER_RUN_ID", &team.child_run);
    crate::provider::process_owner::stamp(&mut cmd);
    let output = cmd.output().expect("sh starts");
    let top: u32 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("the shell prints the command's pid");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let owner = crate::provider::process_owner::current_marker();
    let found = adopted::left_running(
        &team.child_run,
        owner.as_deref(),
        "claude",
        &Default::default(),
        &Default::default(),
    );
    // Run ids repeat across fixtures of one test process: only this tree counts.
    let identity = |pid: u32| crate::runtime::state::adopted_process_wake::identity::stat(pid);
    let ours: Vec<u32> = found
        .iter()
        .map(|background| background.pid)
        .filter(|pid| *pid == top || identity(*pid).is_some_and(|stat| stat.parent == top))
        .collect();
    assert_eq!(
        ours,
        vec![top],
        "path 4: the tree is one wait, its top: {found:?}"
    );
    let covered = adopted::left_running(
        &team.child_run,
        owner.as_deref(),
        "claude",
        &Default::default(),
        &std::collections::BTreeSet::from([top]),
    );
    assert!(
        !covered.iter().any(|background| background.pid == top
            || identity(background.pid).is_some_and(|stat| stat.parent == top)),
        "path 4: nothing below a covered command is adopted: {covered:?}"
    );
    let start = crate::runtime::state::adopted_process_wake::identity::stat(top)
        .unwrap()
        .start_ticks;
    crate::runtime::state::adopted_process_wake::identity::signal_tree(top, start, libc::SIGKILL);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row868_detached_shell_pid_adopts_on_handover_and_net_even_when_owner_marker_is_absent() {
    use crate::runtime::state::adopted_process_wake::identity;
    let run_id = "row868-detached-no-owner-run";
    let spawn_detached = |owner: Option<&str>| -> u32 {
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c")
            .arg("nohup sh -c 'sleep 60; :' >/dev/null 2>&1 & echo $!")
            .env("CHARIOX_PROVIDER_RUN_ID", run_id);
        match owner {
            Some(marker) => {
                cmd.env(crate::provider::process_owner::OWNER_ENV, marker);
            }
            None => {
                cmd.env_remove(crate::provider::process_owner::OWNER_ENV);
            }
        }
        let output = cmd.output().expect("sh starts");
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .expect("detached shell prints pid")
    };
    let own_pid = spawn_detached(None);
    let foreign_pid = spawn_detached(Some("4242:1:other-boot:host:other-home"));
    std::thread::sleep(std::time::Duration::from_millis(200));

    let own_start = identity::stat(own_pid).map(|s| s.start_ticks);
    let foreign_start = identity::stat(foreign_pid).map(|s| s.start_ticks);

    let handover = adopted::handed_over(own_pid, run_id, None, "claude", &Default::default());
    let foreign_handover =
        adopted::handed_over(foreign_pid, run_id, None, "claude", &Default::default());
    let net = adopted::left_running(
        run_id,
        None,
        "claude",
        &Default::default(),
        &Default::default(),
    );

    if let Some(start) = own_start {
        identity::signal_tree(own_pid, start, libc::SIGKILL);
    }
    if let Some(start) = foreign_start {
        identity::signal_tree(foreign_pid, start, libc::SIGKILL);
    }

    let adopted_bg = handover.expect("detached shell PID of this run must be adopted");
    assert_eq!(adopted_bg.pid, own_pid);
    assert_eq!(adopted_bg.adoption, Adoption::HandedOver);
    assert!(
        foreign_handover.is_err(),
        "foreign kernel marker must still be refused: {foreign_handover:?}"
    );
    assert!(
        net.iter()
            .any(|bg| bg.pid == own_pid && bg.adoption == Adoption::LeftRunning),
        "turn-end automatic net must adopt our detached shell PID: {net:?}"
    );
    assert!(
        !net.iter().any(|bg| bg.pid == foreign_pid),
        "turn-end automatic net must not adopt a foreign kernel's detached PID: {net:?}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn path_2_a_detached_shell_pid_is_adopted_and_stopped_through_runtime() {
    use crate::runtime::state::adopted_process_wake::identity;
    let team = team_with("row868-detached-handover", None, false).await;
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("nohup sh -c 'sleep 60; :' >/dev/null 2>&1 & echo $!")
        .env("CHARIOX_PROVIDER_RUN_ID", &team.child_run);
    match crate::provider::process_owner::current_marker() {
        Some(owner) => {
            cmd.env(crate::provider::process_owner::OWNER_ENV, owner);
        }
        None => {
            cmd.env_remove(crate::provider::process_owner::OWNER_ENV);
        }
    }
    let output = cmd.output().expect("sh starts");
    let pid: u32 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .expect("detached shell prints pid");
    std::thread::sleep(std::time::Duration::from_millis(200));
    let start = identity::stat(pid)
        .expect("detached process is running")
        .start_ticks;

    let answer = team
        .runtime
        .adopt_handed_over_process(&team.task, &run(&team), pid, "detached build".into())
        .expect("detached shell PID of this run must be accepted");
    assert_eq!(answer["pid"], pid);
    assert!(
        answer["command"]
            .as_str()
            .is_some_and(|text| text.contains("sleep 60")),
        "adopted detached process reports its command line: {answer}"
    );
    let wake = team
        .runtime
        .owned
        .durable_state_store
        .agent_wake(answer["wake_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        team.runtime
            .adopted_process_wake_driver
            .as_ref()
            .unwrap()
            .stop_command(&wake),
        "stopping the adopted detached wake stops the detached command"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while identity::running(pid, start) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let survived = identity::running(pid, start);
    if survived {
        identity::signal_tree(pid, start, libc::SIGKILL);
    }
    assert!(!survived, "detached command ended after stop_command");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row868_codex_harness_command_below_provider_adopts_without_env_markers_and_wakes_with_exit_code(
) {
    use crate::runtime::state::adopted_process_wake::identity;
    let team = team_with("row868-codex-tree", None, false).await;
    let scratch = crate::test_support::TestWorktree::new("row868-codex-tree-pids");
    let pty_pid_file = scratch.path().join("pty.pid");
    let pgid_pid_file = scratch.path().join("pgid.pid");
    let server_pid_file = scratch.path().join("server.pid");
    let foreign_pid_file = scratch.path().join("foreign.pid");

    // Stand-in Codex provider process: spawns
    // (1) a PTY-like session-leader shell command with stripped CHARIOX_* markers (exits 3),
    // (2) a non-PTY process-group shell command with stripped CHARIOX_* markers,
    // (3) a provider infrastructure child in Codex's own session & group, and
    // (4) a session-leader child tagged with a foreign run ID.
    let script = format!(
        r#"
python3 -c '
import os, subprocess, time
def clean_env(extra=None):
    e = dict(os.environ)
    e.pop("CHARIOX_PROVIDER_RUN_ID", None)
    e.pop("CHARIOX_PROVIDER_OWNER_INSTANCE", None)
    if extra:
        e.update(extra)
    return e
p_pty = subprocess.Popen(["sh", "-c", "sleep 2; exit 3"], start_new_session=True, env=clean_env())
open({pty:?}, "w").write(str(p_pty.pid))
p_pgid = subprocess.Popen(["sh", "-c", "sleep 60"], preexec_fn=os.setpgrp, env=clean_env())
open({pgid:?}, "w").write(str(p_pgid.pid))
p_srv = subprocess.Popen(["sleep", "60"], env=clean_env())
open({srv:?}, "w").write(str(p_srv.pid))
p_for = subprocess.Popen(["sh", "-c", "sleep 60"], start_new_session=True, env=clean_env({{"CHARIOX_PROVIDER_RUN_ID": "other-run"}}))
open({foreign:?}, "w").write(str(p_for.pid))
time.sleep(60)
'
"#,
        pty = pty_pid_file.display().to_string(),
        pgid = pgid_pid_file.display().to_string(),
        srv = server_pid_file.display().to_string(),
        foreign = foreign_pid_file.display().to_string(),
    );
    let mut provider = command_of_run(&team, &script);
    let provider_pid = provider.id();
    let provider_pids = std::collections::BTreeSet::from([provider_pid]);

    let wait_pid = |path: &std::path::Path| -> u32 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                return pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {}",
                path.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let pty_pid = wait_pid(&pty_pid_file);
    let pgid_pid = wait_pid(&pgid_pid_file);
    let server_pid = wait_pid(&server_pid_file);
    let foreign_pid = wait_pid(&foreign_pid_file);
    let owner = crate::provider::process_owner::current_marker();

    // (1) Session-leader Codex command with stripped env markers is accepted by handed_over
    //     and wakes with exit_code 3 when adopted through the runtime.
    let adopted_pty = adopted::handed_over(
        pty_pid,
        &team.child_run,
        owner.as_deref(),
        "codex",
        &provider_pids,
    )
    .expect("Codex session-leader shell command below provider must be adopted even without env markers");
    assert_eq!(adopted_pty.pid, pty_pid);

    // (2) Non-PTY process-group Codex shell command with stripped env markers is also accepted.
    let adopted_pgid = adopted::handed_over(
        pgid_pid,
        &team.child_run,
        owner.as_deref(),
        "codex",
        &provider_pids,
    )
    .expect("Codex non-PTY process-group shell command below provider must be adopted");
    assert_eq!(adopted_pgid.pid, pgid_pid);

    // (3) Provider's own server (same session and group as provider) is still refused.
    let server_err = adopted::handed_over(
        server_pid,
        &team.child_run,
        owner.as_deref(),
        "codex",
        &provider_pids,
    )
    .expect_err("provider's own server process must be refused");
    assert!(
        server_err.contains("provider's own process"),
        "expected provider-server refusal, got: {server_err}"
    );

    // (4) Child tagged with a foreign run ID is still refused.
    let foreign_err = adopted::handed_over(
        foreign_pid,
        &team.child_run,
        owner.as_deref(),
        "codex",
        &provider_pids,
    )
    .expect_err("child with foreign CHARIOX_PROVIDER_RUN_ID must be refused");
    assert!(
        foreign_err.contains("outside your process tree"),
        "expected foreign-run refusal, got: {foreign_err}"
    );

    // Turn-end automatic net also finds both stripped-env Codex shell commands and skips server/foreign.
    let net = adopted::left_running(
        &team.child_run,
        owner.as_deref(),
        "codex",
        &provider_pids,
        &Default::default(),
    );
    let net_pids: std::collections::BTreeSet<u32> = net.iter().map(|bg| bg.pid).collect();
    assert!(
        net_pids.contains(&pty_pid) && net_pids.contains(&pgid_pid),
        "turn-end net must adopt both Codex shell commands: {net:?}"
    );
    assert!(
        !net_pids.contains(&server_pid) && !net_pids.contains(&foreign_pid),
        "turn-end net must skip Codex server and foreign run: {net:?}"
    );

    // Arm the PTY command through the runtime and confirm it wakes with exit_code 3.
    let mut wake = crate::runtime::state::tool_dispatch::agent_wakes::new_wake(
        &team.task,
        adopted::KIND,
        "./build-and-test.sh".into(),
        crate::session::unix_epoch_ms(),
    );
    wake.state = "starting".into();
    wake.pid = Some(pty_pid);
    wake.detail = serde_json::to_value(adopted_pty.detail()).unwrap();
    team.runtime
        .owned
        .arm_wake_source(&team.task, &wake)
        .expect("arming adopted wake succeeds");
    let ended = until_ended(&team, &wake.id).await;
    assert_eq!(
        ended.exit_code,
        Some(3),
        "adopted Codex command wakes with exit code 3"
    );
    let payload = ended_payload(&team, &wake.id);
    assert!(
        payload.to_string().contains("\"exit_code\":3"),
        "wake payload carries exit_code 3: {payload}"
    );

    if let Some(start) = identity::stat(provider_pid).map(|s| s.start_ticks) {
        identity::signal_tree(provider_pid, start, libc::SIGKILL);
    }
    let _ = provider.wait();
}

/// A stand-in for OpenCode 2 and the `opencode-pty daemon` it starts with the first command and
/// keeps: the daemon leads its own session, directly below the provider or, `detached`, below
/// nobody. `busy` leaves one command below the daemon and one that lost its parent (`nohup &`).
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct OpenCodeHelper {
    provider: std::process::Child,
    run: String,
    helper: u32,
    /// The command below the daemon and the one that lost its parent.
    commands: Vec<u32>,
    _folder: crate::test_support::TestWorktree,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl OpenCodeHelper {
    fn start(name: &str, detached: bool, busy: bool) -> Self {
        let folder = crate::test_support::TestWorktree::new(name);
        let at = folder.path();
        // `sh` under the daemon's name runs the script called `daemon`: the same first words.
        std::os::unix::fs::symlink("/bin/sh", at.join("opencode-pty")).unwrap();
        std::fs::write(
            at.join("daemon"),
            "if [ -e busy ]; then sh -c 'sleep 60; :' & echo $! > below.pid; fi\n\
             echo $$ > helper.pid\nread _\n",
        )
        .unwrap();
        std::fs::write(
            at.join("provider.py"),
            r#"
import os, subprocess, sys, time
os.mkfifo("idle")
subprocess.Popen([os.getcwd() + "/opencode-pty", "daemon", "--runtime-dir", os.getcwd(), "--name", "n"],
                 stdin=os.open("idle", os.O_RDWR), start_new_session=True)
if os.path.exists("busy"):
    subprocess.run(["sh", "-c", "nohup sleep 60 >/dev/null 2>&1 & echo $! > left.pid"])
if sys.argv[1] == "stays":
    time.sleep(60)
"#,
        )
        .unwrap();
        if busy {
            std::fs::write(at.join("busy"), "").unwrap();
        }
        // A folder of its own names the run: what an earlier stand-in left is not this one's.
        let run = at.file_name().unwrap().to_string_lossy().into_owned();
        let mut cmd = std::process::Command::new("python3");
        cmd.args(["provider.py", if detached { "ends" } else { "stays" }])
            .current_dir(at)
            .env("CHARIOX_PROVIDER_RUN_ID", &run);
        crate::provider::process_owner::stamp(&mut cmd);
        let mut provider = cmd.spawn().expect("python3 starts");
        if detached {
            provider.wait().unwrap();
        }
        // Each is the program it will be, not the copy of its parent it is for a moment.
        let started = |file: &str, words: &str| -> u32 {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let pid = std::fs::read_to_string(at.join(file))
                    .ok()
                    .and_then(|text| text.trim().parse::<u32>().ok());
                if let Some(pid) =
                    pid.filter(|pid| adopted::identity::arguments(*pid).join(" ").contains(words))
                {
                    return pid;
                }
                assert!(std::time::Instant::now() < deadline, "{file} is not there");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let helper = started("helper.pid", "opencode-pty daemon");
        let commands = if busy {
            vec![
                started("below.pid", "sleep 60; :"),
                started("left.pid", "sleep 60"),
            ]
        } else {
            Vec::new()
        };
        Self {
            provider,
            run,
            helper,
            commands,
            _folder: folder,
        }
    }

    fn provider_pids(&self) -> std::collections::BTreeSet<u32> {
        std::collections::BTreeSet::from([self.provider.id()])
    }

    fn left_running(&self) -> Vec<adopted::Background> {
        adopted::left_running(
            &self.run,
            crate::provider::process_owner::current_marker().as_deref(),
            "opencode",
            &self.provider_pids(),
            &Default::default(),
        )
    }

    fn handed_over(&self, pid: u32) -> Result<adopted::Background, String> {
        adopted::handed_over(
            pid,
            &self.run,
            crate::provider::process_owner::current_marker().as_deref(),
            "opencode",
            &self.provider_pids(),
        )
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for OpenCodeHelper {
    fn drop(&mut self) {
        for pid in self.commands.iter().copied().chain([self.helper]) {
            if let Some(stat) = adopted::identity::stat(pid) {
                adopted::identity::signal_tree(pid, stat.start_ticks, libc::SIGKILL);
            }
        }
        let _ = self.provider.kill();
        let _ = self.provider.wait();
    }
}

/// Row 2319: OpenCode 2 keeps the daemon that runs its commands, so an agent that ran one command
/// showed "Waiting on …/opencode-pty daemon" for good, and the daemon's end started a turn.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn row2319_the_daemon_opencode_keeps_for_its_commands_is_no_command() {
    for detached in [false, true] {
        let opencode = OpenCodeHelper::start("row2319-idle", detached, false);
        let found = opencode.left_running();
        assert!(
            found.is_empty(),
            "detached {detached}: the agent left nothing running: {found:?}"
        );
        let refused = opencode
            .handed_over(opencode.helper)
            .expect_err("the daemon is not the agent's to hand over");
        assert!(
            refused.contains("provider's own process"),
            "detached {detached}: {refused}"
        );
    }
}

/// Row 2319: what the agent did leave running still counts, once each, also below the daemon.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn row2319_commands_left_running_beside_and_below_opencodes_daemon_still_count() {
    for detached in [false, true] {
        let opencode = OpenCodeHelper::start("row2319-busy", detached, true);
        let found: std::collections::BTreeSet<u32> = opencode
            .left_running()
            .iter()
            .map(|background| background.pid)
            .collect();
        assert_eq!(
            found,
            opencode.commands.iter().copied().collect(),
            "detached {detached}: the two commands, each once, and not the daemon {}",
            opencode.helper
        );
        for pid in &opencode.commands {
            assert_eq!(
                opencode.handed_over(*pid).map(|command| command.pid),
                Ok(*pid)
            );
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2846_recover_a_handed_over_command_once_and_only_with_its_start_time() {
    use crate::runtime::state::wake_driver::{Recovery, WakeDriver};
    for ended_during_restart in [false, true] {
        let team = team_with("recover-handover", None, false).await;
        let scratch = crate::test_support::TestWorktree::new("recover-handover");
        let done = scratch.path().join("release");
        let mut command = command_of_run(&team, &format!(
            "for i in $(seq 1 400); do if test -f {done:?}; then exit 7; fi; sleep 0.05; done; exit 99"
        ));
        let answer = team
            .runtime
            .adopt_handed_over_process(
                &team.task,
                &run(&team),
                command.id(),
                "the long build".into(),
            )
            .unwrap();
        let wake_id = answer["wake_id"].as_str().unwrap();
        let wake = wakes(&team)
            .into_iter()
            .find(|wake| wake.id == wake_id)
            .unwrap();
        let driver = team.runtime.adopted_process_wake_driver.as_ref().unwrap();
        driver.cancel(&wake).unwrap(); // Only the in-memory watch went away.
        let mut reused = wake.clone();
        let mut detail = adopted::AdoptedProcessDriver::detail(&wake).unwrap();
        detail.start_ticks = detail.start_ticks.wrapping_add(1);
        reused.detail = serde_json::to_value(detail).unwrap();
        let wrong = driver.recover(&reused);
        if ended_during_restart {
            std::fs::write(&done, b"").unwrap();
            let timeout = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while adopted::identity::stat(command.id()).is_some_and(|stat| !stat.ended) {
                if std::time::Instant::now() > timeout {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        // The liveness sweep can find a persisted running wake with no local
        // watcher. A second sweep must not admit another end.
        for _ in 0..2 {
            team.runtime
                .sweep_driver_liveness(crate::session::unix_epoch_ms())
                .unwrap();
        }
        std::fs::write(&done, b"").unwrap();
        let ended = until_ended(&team, wake_id).await;
        assert_eq!(command.wait().unwrap().code(), Some(7));
        assert!(
            matches!(wrong, Recovery::EndedUnwatched(_)),
            "reused PID: {wrong:?}"
        );
        assert_eq!(
            ended.exit_code,
            Some(7),
            "down at exit = {ended_during_restart}: {ended:?}"
        );
        let receipts: Vec<_> = team
            .runtime
            .owned
            .durable_state_store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.source_id == wake_id)
            .collect();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].payload["public_answer"]["exit_code"], 7);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2846_unwatched_exit_during_a_sweep_or_after_cancellation() {
    use crate::durable_state::agent_lifecycle::Operation;
    use crate::runtime::state::wake_driver::{Liveness, WakeDriver};
    struct ReapedChild(Option<std::process::Child>);
    impl ReapedChild {
        fn id(&self) -> u32 {
            self.0.as_ref().expect("child still running").id()
        }
        fn kill_and_wait(&mut self) {
            let mut child = self.0.take().expect("child still running");
            let killed = child.kill();
            let waited = child.wait();
            killed.unwrap();
            waited.unwrap();
        }
    }
    impl Drop for ReapedChild {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    for (cancel, gone) in [(true, false), (true, true), (false, true)] {
        let team = team_with("stale-sweep", None, false).await;
        let mut command = ReapedChild(Some(command_of_run(&team, "exec sleep 30")));
        let answer = team
            .runtime
            .adopt_handed_over_process(&team.task, &run(&team), command.id(), "stale sweep".into())
            .unwrap();
        let wake = wakes(&team)
            .into_iter()
            .find(|w| w.id == answer["wake_id"].as_str().unwrap())
            .unwrap();
        let driver = team.runtime.adopted_process_wake_driver.as_ref().unwrap();
        if cancel {
            team.runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::SettleSupersededWake {
                    id: wake.id.clone(),
                })
                .unwrap();
        }
        driver.cancel(&wake).unwrap();
        if gone {
            command.kill_and_wait();
        }
        let recovery = driver.recover(&wake);
        team.runtime
            .report_ended_wake(&wake, crate::session::unix_epoch_ms(), recovery)
            .unwrap();
        if !gone {
            command.kill_and_wait();
        }
        assert!(!matches!(driver.liveness(&wake), Liveness::Live));
        let notices = team
            .runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&team.room, Some(&team.child))
            .unwrap()
            .into_iter()
            .filter(|e| {
                e.kind == crate::history::SessionHistoryEntryKind::Notice
                    && e.text.contains("Wake alert")
                    && e.text.contains("stale sweep")
            })
            .map(|e| e.text)
            .collect::<Vec<_>>();
        if cancel {
            assert!(notices.is_empty(), "{notices:?}");
        } else {
            assert_eq!(notices.len(), 1);
            assert!(
                notices[0].contains("ended while it was not watched"),
                "{notices:?}"
            );
            assert!(!notices[0].contains("kernel was down"));
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2846_the_same_exited_pid_keeps_its_watch_and_its_status() {
    use crate::runtime::state::wake_driver::{Recovery, WakeDriver};
    for adoption in [Adoption::LeftRunning, Adoption::BelowProvider] {
        let team = team_with("retained-status", None, false).await;
        let mut command = command_of_run(&team, "exec sleep 30");
        let handover = || {
            team.runtime.adopt_handed_over_process(
                &team.task,
                &run(&team),
                command.id(),
                "retained status".into(),
            )
        };
        let answer = handover().unwrap();
        let mut wake = wakes(&team)
            .into_iter()
            .find(|w| w.id == answer["wake_id"].as_str().unwrap())
            .unwrap();
        let driver = team.runtime.adopted_process_wake_driver.as_ref().unwrap();
        driver.cancel(&wake).unwrap();
        let mut detail = adopted::AdoptedProcessDriver::detail(&wake).unwrap();
        detail.adoption = adoption;
        wake.detail = serde_json::to_value(detail).unwrap();
        command.kill().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while adopted::identity::stat(command.id()).is_some_and(|stat| !stat.ended)
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let again = team.runtime.adopt_handed_over_process(
            &team.task,
            &run(&team),
            command.id(),
            "same command".into(),
        );
        let recovery = driver.recover(&wake);
        command.wait().unwrap();
        assert_eq!(again.unwrap()["already_watching"], true);
        assert!(matches!(recovery, Recovery::Reattached));
        assert_eq!(
            until_ended(&team, &wake.id).await.exit_code,
            Some(adopted::identity::decode_status(libc::SIGKILL))
        );
    }
}
