//! A provider process the kernel ends for a restart leaves the jobs its tools
//! detached running, under the same agent.
use super::PtyManager;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};
use std::time::{Duration, Instant};

use crate::test_support::process_alive as alive;

fn agent_run(
    worktree: &crate::test_support::TestWorktree,
    run_id: &str,
    agent_id: &str,
    script: &str,
) -> RuntimeProviderRun {
    agent_run_on(worktree, run_id, agent_id, script, None)
}

fn agent_run_on(
    worktree: &crate::test_support::TestWorktree,
    run_id: &str,
    agent_id: &str,
    script: &str,
    pty_target: Option<&str>,
) -> RuntimeProviderRun {
    let request = LaunchProviderRequest::new("pty-room", "codex", "codex", "default", "gpt")
        .with_agent_id(agent_id);
    RuntimeProviderRun::new(
        run_id,
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "pty-detached-job".into(),
            pty_target: pty_target.map(Into::into),
            pty_program: Some("/bin/sh".into()),
            pty_args: vec!["-c".into(), script.into()],
            pty_env: [
                (
                    "DETACHED".to_string(),
                    worktree.path().join("detached.pid").display().to_string(),
                ),
                (
                    "TOOL".to_string(),
                    worktree.path().join("tool.pid").display().to_string(),
                ),
            ]
            .into(),
            pty_env_remove: Vec::new(),
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: None,
        },
    )
}

fn pid(worktree: &crate::test_support::TestWorktree, name: &str) -> Option<i32> {
    std::fs::read_to_string(worktree.path().join(name))
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
}

fn wait_for_pids(worktree: &crate::test_support::TestWorktree, names: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while names.iter().any(|name| pid(worktree, name).is_none()) {
        assert!(Instant::now() < deadline, "the agent's jobs did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let the resource watch observe them, as it would during a turn.
    std::thread::sleep(Duration::from_millis(600));
}

/// Whether the agent's detached job is listed under it, then stopped with it.
fn listed_then_stopped(agent_id: &str, job: i32) -> (bool, bool) {
    let owner = crate::runtime::process_resources::SessionProcessOwner::Agent(agent_id.into());
    let listed = crate::runtime::process_resources::released_keys_for_session("pty-room")
        .into_iter()
        .filter(|(row_owner, _)| *row_owner == owner)
        .flat_map(|(_, key)| crate::runtime::process_resources::samples_for_key(&key))
        .any(|row| row.pid == job as u32);
    crate::runtime::process_resources::stop_released(Some("pty-room"), Some(&owner));
    let deadline = Instant::now() + Duration::from_secs(2);
    while alive(job) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    (listed, !alive(job))
}

#[test]
fn a_job_the_agents_tool_detached_outlives_its_provider_process() {
    let worktree = crate::test_support::TestWorktree::new("pty-detached-job");
    // A tool command the provider still runs sits in a session of its own.
    let run = agent_run(
        &worktree,
        "pty-detach-run",
        "pty-agent",
        &format!(
            r#"(nohup {} </dev/null >/dev/null 2>&1 &)
{} </dev/null >/dev/null 2>&1 &
while IFS= read -r line; do :; done"#,
            crate::test_support::detached_job("\"$DETACHED\"", 8898),
            crate::test_support::session_job("\"$TOOL\"", 8899),
        ),
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    wait_for_pids(&worktree, &["detached.pid", "tool.pid"]);
    let (job, command) = (
        pid(&worktree, "detached.pid").unwrap(),
        pid(&worktree, "tool.pid").unwrap(),
    );
    let cleanup_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match manager.remove_process(run.id()) {
            Ok(_) => break,
            Err(crate::error::DaemonError::PtyCleanup { .. })
                if Instant::now() < cleanup_deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("the provider process ends: {other:?}"),
        }
    }
    std::thread::sleep(Duration::from_millis(600));
    let (job_alive, command_alive) = (alive(job), alive(command));
    let (listed, stopped) = listed_then_stopped("pty-agent", job);
    for pid in [job, command] {
        // SAFETY: the positive PIDs of the jobs this test started; never a group.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(
        job_alive,
        "a job the agent detached ended with its provider process"
    );
    assert!(
        !command_alive,
        "a tool command the provider still ran survived its restart"
    );
    assert!(listed, "the detached job is not listed under its agent");
    assert!(
        stopped,
        "stopping the agent's released processes left the job running"
    );
}

#[test]
fn a_job_the_agents_tool_detached_outlives_a_provider_process_that_died() {
    let worktree = crate::test_support::TestWorktree::new("pty-died-job");
    let run = agent_run(
        &worktree,
        "pty-died-run",
        "pty-died-agent",
        &format!(
            r#"(nohup {} </dev/null >/dev/null 2>&1 &)
sleep 1; exit 3"#,
            crate::test_support::detached_job("\"$DETACHED\"", 8897),
        ),
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    wait_for_pids(&worktree, &["detached.pid"]);
    let job = pid(&worktree, "detached.pid").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !manager
        .poll_process_state(run.id())
        .is_ok_and(|state| state.is_exited())
    {
        assert!(
            Instant::now() < deadline,
            "the provider process did not end"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    manager
        .remove_process_retrying(run.id())
        .expect("the provider process is removed");
    std::thread::sleep(Duration::from_millis(600));
    let job_alive = alive(job);
    let (listed, stopped) = listed_then_stopped("pty-died-agent", job);
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(job, libc::SIGKILL) };
    assert!(
        job_alive,
        "a job the agent detached ended with its dead provider process"
    );
    assert!(listed, "the detached job is not listed under its agent");
    assert!(
        stopped,
        "stopping the agent's released processes left the job running"
    );
}

fn parent_of(pid: i32) -> Option<i32> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat[stat.rfind(')')? + 1..]
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        })
}

/// A replacement (settings change, workflow provider swap) ends the old provider, not the agent:
/// a job that detached after a Stop captured the tree is the agent's, not the old provider's.
#[test]
fn a_replaced_provider_exits_and_its_detached_job_stays_the_agents() {
    let worktree = crate::test_support::TestWorktree::new("pty-replaced-job");
    // The job starts under a tool shell that returns two seconds later, leaving it detached.
    let run = agent_run(
        &worktree,
        "pty-replaced-run",
        "pty-replaced-agent",
        &format!(
            r#"({} </dev/null >/dev/null 2>&1 & sleep 2) &
while IFS= read -r line; do :; done"#,
            crate::test_support::session_job("\"$DETACHED\"", 8896),
        ),
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    wait_for_pids(&worktree, &["detached.pid"]);
    let job = pid(&worktree, "detached.pid").unwrap();
    let tool_shell = parent_of(job).expect("the job has a parent");
    // A Stop captures the provider's tree while the tool shell still parents the job.
    manager
        .capture_prompt_abort_processes(run.id())
        .expect("the tree is captured");
    let deadline = Instant::now() + Duration::from_secs(5);
    while parent_of(job) == Some(tool_shell) {
        assert!(Instant::now() < deadline, "the tool shell did not return");
        std::thread::sleep(Duration::from_millis(20));
    }
    let provider = manager
        .process_id(run.id())
        .ok()
        .flatten()
        .expect("the provider process has a PID") as i32;
    manager
        .remove_process_retrying(run.id())
        .expect("the old provider retires");
    let provider_exited = !alive(provider);
    std::thread::sleep(Duration::from_millis(600));
    let job_alive = alive(job);
    let (listed, stopped) = listed_then_stopped("pty-replaced-agent", job);
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(job, libc::SIGKILL) };
    assert!(provider_exited, "the old provider survived its replacement");
    assert!(
        job_alive,
        "a job the agent detached ended with its replaced provider"
    );
    assert!(listed, "the detached job is not listed under its agent");
    assert!(
        stopped,
        "stopping the agent's released processes left the job running"
    );
}

/// The leader exited, and nothing polled it before the retirement reaps it: the agent still
/// takes the detached job, and nothing is signalled by the reaped PID.
#[test]
fn a_leader_that_exited_unpolled_retires_and_its_detached_job_stays_the_agents() {
    let worktree = crate::test_support::TestWorktree::new("pty-exited-leader");
    let run = agent_run(
        &worktree,
        "pty-exited-run",
        "pty-exited-agent",
        &format!(
            r#"(nohup {} </dev/null >/dev/null 2>&1 &)
sleep 1; exit 3"#,
            crate::test_support::detached_job("\"$DETACHED\"", 8893),
        ),
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    wait_for_pids(&worktree, &["detached.pid"]);
    let job = pid(&worktree, "detached.pid").unwrap();
    let leader = manager
        .process_id(run.id())
        .ok()
        .flatten()
        .expect("the provider process has a PID") as i32;
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(leader) {
        assert!(
            Instant::now() < deadline,
            "the provider process did not end"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    manager
        .remove_process_retrying(run.id())
        .expect("the exited provider retires");
    std::thread::sleep(Duration::from_millis(600));
    let job_alive = alive(job);
    let (listed, stopped) = listed_then_stopped("pty-exited-agent", job);
    // SAFETY: the positive PID of the job this test started; never a group.
    unsafe { libc::kill(job, libc::SIGKILL) };
    assert!(
        job_alive,
        "a job the agent detached ended with its exited provider"
    );
    assert!(listed, "the detached job is not listed under its agent");
    assert!(
        stopped,
        "stopping the agent's released processes left the job running"
    );
}

/// The start time of a running `pid` (/proc stat field 22): its birth, so a reused PID is
/// never taken for it.
fn birth(pid: i32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
    let state = fields.next()?;
    if state.starts_with('Z') || state.starts_with('X') {
        return None;
    }
    fields.nth(18).map(str::to_owned)
}

/// The commands the fixture's tool started, each with the birth it recorded before it ran.
fn started_commands(worktree: &crate::test_support::TestWorktree) -> Vec<(i32, String)> {
    std::fs::read_to_string(worktree.path().join("tool.pid"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (pid, start) = line.split_once(' ')?;
            Some((pid.parse().ok()?, start.trim().to_owned()))
        })
        .filter(|(pid, start)| *pid > 1 && !start.is_empty())
        .collect()
}

/// Ends the fixture's recorded commands that still run, however the test ends. Each one is
/// pinned by a pidfd before its birth is checked, so a reused PID is never signalled.
struct FixtureCommands<'a>(&'a crate::test_support::TestWorktree);

impl Drop for FixtureCommands<'_> {
    fn drop(&mut self) {
        for (pid, start) in started_commands(self.0) {
            // SAFETY: opens a handle to a positive PID; it pins that exact process.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
            if fd < 0 {
                continue;
            }
            if birth(pid).as_deref() == Some(start.as_str()) {
                // SAFETY: signals the pinned process whose birth matched the fixture's record.
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd,
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    )
                };
            }
            // SAFETY: closes the handle opened above.
            unsafe { libc::close(fd as i32) };
        }
    }
}

/// A tool keeps starting commands of their own sessions while the provider retires: the frozen
/// tree takes every one of them, however late it forked.
#[test]
fn commands_a_tool_starts_while_its_provider_retires_end_with_it() {
    let worktree = crate::test_support::TestWorktree::new("pty-racing-child");
    let run = agent_run(
        &worktree,
        "pty-racing-run",
        "pty-racing-agent",
        r#"(while :; do setsid sh -c 'echo "$$ $(cut -d" " -f22 /proc/$$/stat)" >> "$TOOL"; exec sleep 8892' </dev/null >/dev/null 2>&1 & sleep 0.02; done) &
while IFS= read -r line; do :; done"#,
    );
    let _commands = FixtureCommands(&worktree);
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    let deadline = Instant::now() + Duration::from_secs(5);
    while started_commands(&worktree).len() < 3 {
        assert!(Instant::now() < deadline, "the tool started no commands");
        std::thread::sleep(Duration::from_millis(20));
    }
    let leader = manager
        .process_id(run.id())
        .ok()
        .flatten()
        .expect("the provider process has a PID") as i32;
    manager
        .remove_process_retrying(run.id())
        .expect("the provider retires");
    let provider_exited = !alive(leader);
    std::thread::sleep(Duration::from_millis(300));
    let survivors: Vec<_> = started_commands(&worktree)
        .into_iter()
        .filter(|(pid, start)| birth(*pid).as_deref() == Some(start.as_str()))
        .collect();
    assert!(provider_exited, "the provider survived its retirement");
    assert!(
        survivors.is_empty(),
        "commands the tool started during retirement survived it: {survivors:?}"
    );
}

/// Cancelling a turn ends the commands a tool keeps starting while the tree is being stopped,
/// and reports the cancellation settled only once none of them runs.
#[test]
fn a_cancel_ends_commands_a_tool_starts_while_it_stops_and_settles_after() {
    let worktree = crate::test_support::TestWorktree::new("pty-cancel-racing-child");
    let run = agent_run(
        &worktree,
        "pty-cancel-racing-run",
        "pty-cancel-racing-agent",
        r#"(while :; do setsid sh -c 'echo "$$ $(cut -d" " -f22 /proc/$$/stat)" >> "$TOOL"; exec sleep 8893' </dev/null >/dev/null 2>&1 & sleep 0.02; done) &
while IFS= read -r line; do :; done"#,
    );
    let _commands = FixtureCommands(&worktree);
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    let deadline = Instant::now() + Duration::from_secs(5);
    while started_commands(&worktree).len() < 3 {
        assert!(Instant::now() < deadline, "the tool started no commands");
        std::thread::sleep(Duration::from_millis(20));
    }
    let running = || {
        started_commands(&worktree)
            .into_iter()
            .filter(|(pid, start)| birth(*pid).as_deref() == Some(start.as_str()))
            .collect::<Vec<_>>()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let settled_with = loop {
        match manager.terminate_owned_processes(run.id()) {
            Ok(()) => break running(),
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "the cancel never settled: {error}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    std::thread::sleep(Duration::from_millis(300));
    let survivors = running();
    let _ = manager.remove_process_retrying(run.id());
    assert!(
        settled_with.is_empty(),
        "the cancel settled while commands still ran: {settled_with:?}"
    );
    assert!(
        survivors.is_empty(),
        "commands the tool started during the cancel survived it: {survivors:?}"
    );
}

/// A run that opens the same PTY target between two attempts of a cancel never joins the
/// process being stopped, and the cancel still ends that whole process.
#[test]
fn a_run_opening_the_target_between_cancel_attempts_never_joins_the_stopping_process() {
    let worktree = crate::test_support::TestWorktree::new("pty-cancel-fence");
    let idle = "while IFS= read -r line; do :; done";
    let target = Some("pty-cancel-fence-target");
    let first = agent_run_on(
        &worktree,
        "pty-fence-first",
        "pty-fence-agent",
        idle,
        target,
    );
    let second = agent_run_on(
        &worktree,
        "pty-fence-second",
        "pty-fence-agent",
        idle,
        target,
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&first)
        .expect("the provider process starts");
    let leader = manager
        .process_id(first.id())
        .ok()
        .flatten()
        .expect("the provider process has a PID");
    // Whatever the first attempt returns, the endpoint is fenced from now on.
    let _ = manager.terminate_owned_processes(first.id());
    match manager.spawn_for_run(&second) {
        Err(error) => assert!(
            super::cleanup_retained_for_retry(&error),
            "a fenced target is refused for retry: {error}"
        ),
        Ok(()) => assert_ne!(
            manager.process_id(second.id()).ok().flatten(),
            Some(leader),
            "the new run joined the process being stopped"
        ),
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(error) = manager.terminate_owned_processes(first.id()) {
        assert!(
            Instant::now() < deadline,
            "the cancel never settled: {error}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        birth(leader as i32),
        None,
        "the cancel left the provider it fenced running"
    );
    let _ = manager.remove_process_retrying(first.id());
    let _ = manager.remove_process_retrying(second.id());
}

/// Removes the provider process as a restart does, retrying while its end
/// is pending.
fn replace(manager: &mut PtyManager, run: &RuntimeProviderRun) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match manager.remove_process(run.id()) {
            Ok(_) => return,
            Err(crate::error::DaemonError::PtyCleanup { .. }) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("the provider process ends: {other:?}"),
        }
    }
}

/// One rule for a replacement, on every system: what still descends from the
/// provider ends, a foreground job in a group of its own that ignores SIGHUP
/// included; a job whose parent already left was handed off and stays.
#[test]
fn a_pty_replacement_ends_the_foreground_job_and_keeps_the_detached_one() {
    let worktree = crate::test_support::TestWorktree::new("pty-foreground-job");
    let run = agent_run(
        &worktree,
        "pty-foreground-run",
        "pty-foreground-agent",
        &format!(
            r#"(nohup {} </dev/null >/dev/null 2>&1 &)
python3 -c 'import os, signal, time; signal.signal(signal.SIGHUP, signal.SIG_IGN); os.setpgid(0, 0); f = open(os.environ["TOOL"], "w"); f.write(str(os.getpid())); f.close(); time.sleep(8901)' </dev/null >/dev/null 2>&1 &
while IFS= read -r line; do :; done"#,
            crate::test_support::detached_job("\"$DETACHED\"", 8902),
        ),
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    wait_for_pids(&worktree, &["detached.pid", "tool.pid"]);
    let (job, foreground) = (
        pid(&worktree, "detached.pid").unwrap(),
        pid(&worktree, "tool.pid").unwrap(),
    );
    replace(&mut manager, &run);
    let deadline = Instant::now() + Duration::from_secs(2);
    while alive(foreground) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let (job_alive, foreground_alive) = (alive(job), alive(foreground));
    for pid in [job, foreground] {
        // SAFETY: the positive PIDs of the jobs this test started; never a group.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(
        job_alive,
        "a job the agent detached ended with the replacement"
    );
    assert!(
        !foreground_alive,
        "a foreground job the provider still ran outlived its replacement"
    );
}

/// A replacement whose kill does not end a helper the provider still ran at
/// once (asleep where no signal is taken, so the terminal's hangup does not
/// end it either) is not over when the provider's shell is reaped: the PTY is
/// retired only once the chosen helper is gone.
#[cfg(target_os = "linux")]
#[test]
fn a_pty_replacement_whose_helper_outlives_the_reaped_shell_is_not_retired_until_it_is_gone() {
    let worktree = crate::test_support::TestWorktree::new("pty-withheld-helper");
    let run = agent_run(
        &worktree,
        "pty-withheld-run",
        "pty-withheld-agent",
        r#"sh -c 'trap "" HUP; echo $$ > "$TOOL"; exec sleep 8904' </dev/null >/dev/null 2>&1 &
while IFS= read -r line; do :; done"#,
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    let leader = manager
        .process_id(run.id())
        .ok()
        .flatten()
        .expect("the provider process has a PID");
    wait_for_pids(&worktree, &["tool.pid"]);
    let helper = pid(&worktree, "tool.pid").unwrap();
    crate::runtime::process_resources::Run::withhold_kill_for_test(helper as u32, true);
    let mut retired_early = false;
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline && !retired_early {
        retired_early = manager.remove_process(run.id()).is_ok();
        std::thread::sleep(Duration::from_millis(20));
    }
    let shell_reaped = !std::path::Path::new(&format!("/proc/{leader}")).exists();
    let helper_alive_then = alive(helper);
    crate::runtime::process_resources::Run::withhold_kill_for_test(helper as u32, false);
    if !retired_early {
        replace(&mut manager, &run);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while alive(helper) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let helper_alive = alive(helper);
    // SAFETY: the positive PID this test's shell started; never a group.
    unsafe { libc::kill(helper, libc::SIGKILL) };
    assert!(
        !retired_early,
        "the PTY was retired while a helper its replacement chose still ran"
    );
    assert!(
        helper_alive_then,
        "the withheld helper stands in for one still running"
    );
    assert!(shell_reaped, "the provider's shell was reaped meanwhile");
    assert!(
        !helper_alive,
        "a helper the provider still ran outlived its replacement"
    );
}

/// macOS: a provider shell that exits on its own takes its own group with it
/// before its reap frees the group's ID (`Run::may_reap`), so no member of
/// that group is left behind.
#[cfg(target_os = "macos")]
#[test]
fn a_pty_whose_shell_exits_leaves_no_member_of_its_group() {
    let worktree = crate::test_support::TestWorktree::new("pty-natural-exit");
    let run = agent_run(
        &worktree,
        "pty-natural-exit-run",
        "pty-natural-exit-agent",
        r#"sleep 8903 & echo $! > "$TOOL"; exit 0"#,
    );
    let mut manager = PtyManager::new();
    manager
        .spawn_for_run(&run)
        .expect("the provider process starts");
    wait_for_pids(&worktree, &["tool.pid"]);
    let member = pid(&worktree, "tool.pid").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while matches!(
        manager.poll_process_state(run.id()),
        Ok(crate::pty::PtyProcessState::Running)
    ) {
        assert!(Instant::now() < deadline, "the shell did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while alive(member) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let survived = alive(member);
    // SAFETY: the positive PID this test's shell started; never a group.
    unsafe { libc::kill(member, libc::SIGKILL) };
    let _ = manager.remove_process(run.id());
    assert!(
        !survived,
        "a member of the exited shell's group was left running"
    );
}
