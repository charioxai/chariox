//! A Claude process that goes over to the next kernel program keeps the hook files its launch
//! named. When its background command ends after the swap, Claude starts a turn of its own and
//! its prompt hook asks the kernel for that turn's context: the next program must read the
//! request and answer it where the hook waits, or the hook blocks the turn and it ends with no
//! output. Real launch planning and claim, the hot-reload handover document, the Claude runtime
//! and the kernel's own hook handler; the Claude stub runs the hooks its `--settings` names.
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::app::DaemonAppUpperExt as _;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::ProviderPromptSignalBatch;
use crate::provider::RuntimeProviderRun;
use crate::provider::{LaunchProviderRequest, ProviderOwnTurnSignal, ProviderProcessService};
use crate::test_support::TestWorktree;
use chariox_kernel_base::provider::claude_runtime::process::write_json_line;
use serde_json::Value;
use std::time::Duration;
use std::time::Instant;

const STUB_WRAPPER: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.2.0; exit 0; fi
exec node "$0.mjs" "$@"
"#;

// A prompt turn that starts a background command and is still running when the kernel program
// is replaced; it ends after the swap. Then the command ends and Claude runs the prompt hooks of
// its settings for the notification, as Claude Code does, and answers only if they let it.
const STUB: &str = r#"
import { spawn } from "node:child_process"
import { readFileSync } from "node:fs"
import { createInterface } from "node:readline"
const args = process.argv.slice(2)
const settings = JSON.parse(readFileSync(args[args.indexOf("--settings") + 1], "utf8"))
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]()
const say = value => process.stdout.write(JSON.stringify(value) + "\n")
const next = async key => {
  for (;;) {
    const line = await lines.next()
    if (line.done) process.exit(0)
    const value = JSON.parse(line.value)
    if (value[key] !== undefined) return value
  }
}
const uuid = (await next("uuid")).uuid
say({ type: "system", subtype: "init", session_id: "s1", user_message_uuids: [uuid] })
say({ type: "assistant", message: { id: "msg_started", content: [{ type: "text", text: "STARTED" }] } })
await next("release")
say({ type: "assistant", message: { id: "msg_waiting", content: [{ type: "text", text: "I'll reply when it finishes." }] } })
say({ type: "result", subtype: "success", is_error: false, session_id: "s1", user_message_uuids: [uuid] })
say({ type: "system", subtype: "task_notification", task_id: "bg1", tool_use_id: "toolu_bg", status: "completed", session_id: "s1" })
const notification = "<task-notification>\n<task-id>bg1</task-id>\n<tool-use-id>toolu_bg</tool-use-id>\n<status>completed</status>\n</task-notification>"
const input = JSON.stringify({ hook_event_name: "UserPromptSubmit", session_id: "s1", prompt: notification })
const hooks = settings.hooks.UserPromptSubmit[0].hooks.map(hook => new Promise(resolve => {
  const child = spawn("/bin/sh", ["-c", hook.command], { stdio: ["pipe", "pipe", "pipe"] })
  let stderr = ""
  child.stdout.resume()
  child.stderr.on("data", data => { stderr += data })
  child.on("error", error => resolve({ code: `${error}`, stderr }))
  child.on("close", code => resolve({ code, stderr }))
  child.stdin.end(input)
}))
const [primary] = await Promise.all(hooks)
say({ type: "system", subtype: "init", session_id: "s1" })
if (primary.code === 0) {
  say({ type: "assistant", message: { id: "msg_own", content: [{ type: "text", text: "WRELOAD" }] } })
} else {
  say({ type: "assistant", message: { id: "msg_blocked", content: [{ type: "text", text: `HOOK BLOCKED: ${primary.stderr.trim()}` }] } })
}
say({ type: "result", subtype: "success", is_error: false, session_id: "s1" })
await next("never")
"#;

fn prints(batch: &ProviderPromptSignalBatch, text: &str) -> bool {
    batch
        .chunks
        .iter()
        .any(|chunk| String::from_utf8_lossy(&chunk.bytes).contains(text))
}

fn drain_until(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    what: &str,
    mut done: impl FnMut(&ProviderPromptSignalBatch) -> bool,
) -> Vec<ProviderPromptSignalBatch> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut batches = Vec::new();
    loop {
        let batch = drain_claude_events(run, state).unwrap();
        let finished = done(&batch);
        batches.push(batch);
        if finished {
            return batches;
        }
        assert!(
            Instant::now() < deadline,
            "never saw {what}; Claude printed: {}",
            batches
                .iter()
                .flat_map(|batch| batch.notices.iter().chain(&batch.terminal_failure))
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn envelope(text: &str) -> PromptEnvelope {
    PromptEnvelope::new(
        text,
        "",
        Vec::new(),
        crate::prompt_assembly::PromptManifest::current(),
    )
}

/// The Claude stub as the agent's provider; the worktree holding it lives as long as the test.
fn stub_claude() -> (TestWorktree, LaunchProviderRequest) {
    let stub_dir = TestWorktree::new("claude-handover-hooks");
    let stub = stub_dir.path().join("claude");
    std::fs::write(&stub, STUB_WRAPPER).unwrap();
    std::fs::write(stub_dir.path().join("claude.mjs"), STUB).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_CLAUDE_BIN", &stub);
    let request = LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet");
    (stub_dir, request)
}

/// As `stub_claude`, with Claude starting the shell command `child` (`{dir}` names the stub's
/// directory) when it starts, before it reads anything.
fn stub_claude_with_child(child: &str) -> (TestWorktree, LaunchProviderRequest) {
    let (stub_dir, request) = stub_claude();
    let child = child.replace("{dir}", &stub_dir.path().display().to_string());
    let stub = STUB.replacen(
        "const args = process.argv.slice(2)",
        &format!(
            "spawn(\"/bin/sh\", [\"-c\", {}], {{ stdio: \"ignore\" }})\nconst args = process.argv.slice(2)",
            serde_json::to_string(&child).unwrap()
        ),
        1,
    );
    std::fs::write(stub_dir.path().join("claude.mjs"), stub).unwrap();
    (stub_dir, request)
}

/// The first program runs the prompt's turn (`while_running` acts on it) and is replaced while
/// it runs: the process goes over to the next program through the handover document as `edit`
/// leaves it. Returns the first program's run, and its memory watch of the process, paused
/// while the test lasts: `exec` ends every thread of the first program; in process the watch
/// would still act on a process it no longer owns.
fn hand_over_a_running_turn(
    request: &LaunchProviderRequest,
    while_running: impl FnOnce(&RuntimeProviderRun, &mut ClaudeRuntimeState),
    edit: impl FnOnce(&mut Value),
) -> (RuntimeProviderRun, std::sync::mpsc::Sender<()>) {
    let (run, state) = a_running_turn(request, while_running);
    let first_program_watch = crate::runtime::process_resources::pause_sampling_for_key(run.id());
    let prepared = crate::hot_reload::PreparedForTests::new();
    let handover = hand_over_claude_runtime(state).expect("a running turn is handed over");
    crate::hot_reload::hand_over_claude(&run, handover);
    crate::hot_reload::pass_prepared_document_to_next_program_for_tests(prepared, edit);
    (run, first_program_watch)
}

/// The prompt's turn, running in the first program (`while_running` acts on it).
fn a_running_turn(
    request: &LaunchProviderRequest,
    while_running: impl FnOnce(&RuntimeProviderRun, &mut ClaudeRuntimeState),
) -> (RuntimeProviderRun, ClaudeRuntimeState) {
    let run = ProviderProcessService::new()
        .start_run_provider_only(request.clone())
        .expect("the first program launches Claude")
        .run()
        .clone();
    let mut binding = initialize_claude_runtime(&run).unwrap();
    submit_claude_prompt(
        &run,
        &mut binding.state,
        &envelope("sleep in the background"),
    )
    .unwrap();
    drain_until(&run, &mut binding.state, "the prompt's turn", |batch| {
        prints(batch, "STARTED")
    });
    while_running(&run, &mut binding.state);
    (run, binding.state)
}

/// The next program plans the agent's run again; the run claims the handed-over process.
fn claim_in_the_next_program(
    request: LaunchProviderRequest,
    run: &RuntimeProviderRun,
) -> RuntimeProviderRun {
    let next = ProviderProcessService::new()
        .start_run_provider_only(request)
        .expect("the next program claims the handed-over run")
        .run()
        .clone();
    assert_eq!(next.id(), run.id(), "the next run is the handed-over one");
    next
}

/// The adopted turn ends; then the background command ends and Claude's own turn asks for its
/// context, which the kernel answers as it answers any notification turn, through the run's
/// context file. Returns the own turn's batches and whether the kernel read the request.
fn finish_the_turn_and_run_claudes_own_turn(
    next: &RuntimeProviderRun,
) -> (
    Vec<ProviderPromptSignalBatch>,
    Vec<ProviderPromptSignalBatch>,
    bool,
) {
    let mut binding = initialize_claude_runtime(next).unwrap();
    submit_claude_prompt(
        next,
        &mut binding.state,
        &envelope("sleep in the background"),
    )
    .unwrap();
    write_json_line(&mut binding.state.stdin, &json!({ "release": true })).unwrap();
    let adopted_turn = drain_until(
        next,
        &mut binding.state,
        "the end of the prompt's turn",
        |batch| batch.prompt_completed,
    );
    let mut asked = false;
    let own_turn = drain_until(
        next,
        &mut binding.state,
        "the end of Claude's own turn",
        |batch| {
            if let Some(request) = &batch.claude_notification_context {
                asked = true;
                crate::app::write_claude_hook_context_response(
                    &next.pty_env()["CHARIOX_CLAUDE_NATIVE_CONTEXT"],
                    &request.request_id,
                    "The background command finished.",
                )
                .expect("the kernel answers the hook");
            }
            matches!(
                batch.provider_own_turn,
                ProviderOwnTurnSignal::Ended | ProviderOwnTurnSignal::StartedAndEnded
            )
        },
    );
    binding.state.child.stop();
    (adopted_turn, own_turn, asked)
}

fn assert_claudes_own_turn_answered(own_turn: &[ProviderPromptSignalBatch], asked: bool) {
    let output = own_turn
        .iter()
        .flat_map(|batch| &batch.chunks)
        .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
        .collect::<String>();
    assert!(
        asked,
        "the next program never read the request the handed-over process's hook wrote: {output}"
    );
    assert!(
        own_turn.iter().any(|batch| prints(batch, "WRELOAD")),
        "the turn Claude started after the swap ran without its context: {output}"
    );
    assert!(
        own_turn
            .iter()
            .all(|batch| batch.terminal_failure.is_none()),
        "Claude's own turn ends as a turn, not as a failure"
    );
}

#[test]
fn a_handed_over_claude_turn_claude_starts_after_the_swap_gets_its_context_and_answers() {
    crate::test_support::isolated_env_test!();
    let (_stub, request) = stub_claude();
    let (run, _first_program_watch) = hand_over_a_running_turn(&request, |_, _| {}, |_| {});
    let next = claim_in_the_next_program(request, &run);
    for key in [
        "CHARIOX_CLAUDE_NATIVE_EVENTS",
        "CHARIOX_CLAUDE_NATIVE_CONTEXT",
        "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
        "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
        "CHARIOX_CLAUDE_SETTINGS_FILE",
        "CHARIOX_CLAUDE_USAGE_FILE",
    ] {
        assert_eq!(
            next.pty_env().get(key),
            run.pty_env().get(key),
            "the next run names the handed-over process's {key}"
        );
    }
    assert!(
        next.pty_args()
            .contains(&run.pty_env()["CHARIOX_CLAUDE_SETTINGS_FILE"]),
        "a process the run starts again reads the same settings and hooks"
    );
    let (_, own_turn, asked) = finish_the_turn_and_run_claudes_own_turn(&next);
    assert_claudes_own_turn_answered(&own_turn, asked);
}

/// The document the previous release writes: a Claude process and its turn carry only the
/// fields that release's own handover (the hot-reload fixture) has.
fn as_the_previous_release_writes_it(document: &mut Value) {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hot_reload");
    let fixture = std::fs::read_dir(&fixtures)
        .unwrap()
        .filter_map(Result::ok)
        .find(|file| file.path().extension().is_some_and(|ext| ext == "json"))
        .expect("the previous release's handover");
    let fixture: Value = serde_json::from_slice(&std::fs::read(fixture.path()).unwrap()).unwrap();
    let written = fixture["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|provider| provider["process"].get("claude"))
        .expect("the previous release hands over a Claude turn");
    let keep_written = |value: &mut Value, written: &Value| {
        let written = written.as_object().unwrap();
        value
            .as_object_mut()
            .unwrap()
            .retain(|key, _| written.contains_key(key));
    };
    for provider in document["providers"].as_array_mut().unwrap() {
        if let Some(claude) = provider["process"].get_mut("claude") {
            keep_written(claude, written);
            keep_written(&mut claude["turn"], &written["turn"]);
        }
    }
}

#[test]
fn a_claude_turn_the_previous_release_hands_over_gets_its_context_after_the_swap() {
    crate::test_support::isolated_env_test!();
    let (_stub, request) = stub_claude();
    let (run, _first_program_watch) =
        hand_over_a_running_turn(&request, |_, _| {}, as_the_previous_release_writes_it);
    let next = claim_in_the_next_program(request, &run);
    let (_, own_turn, asked) = finish_the_turn_and_run_claudes_own_turn(&next);
    assert_claudes_own_turn_answered(&own_turn, asked);
}

#[test]
fn a_claimed_claude_run_under_managed_isolation_mounts_the_hook_files_it_names() {
    crate::test_support::isolated_env_test!();
    let (_stub, request) = stub_claude();
    let (run, _first_program_watch) = hand_over_a_running_turn(&request, |_, _| {}, |_| {});

    // The next program confines what it starts: /tmp is masked, and only the directories the
    // launch binds are reachable. A process the run starts in place of the handed-over one (after
    // an abort, a stall or a model change) runs these arguments.
    let provider_home = TestWorktree::new("claude-handover-managed-home");
    let workspace = TestWorktree::new("claude-handover-managed-workspace");
    std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, "1");
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", provider_home.path());
    let request = request
        .with_working_directory(workspace.path().to_path_buf())
        .with_workspace_live_sync_roots(vec![workspace.path().to_path_buf()]);
    let next = claim_in_the_next_program(request, &run);
    std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);

    let args = next.pty_args();
    let settings = &args[args
        .iter()
        .rposition(|arg| arg == "--settings")
        .expect("the run names its settings")
        + 1];
    assert_eq!(
        settings,
        &run.pty_env()["CHARIOX_CLAUDE_SETTINGS_FILE"],
        "the run reads the handed-over process's settings"
    );
    let hook_files = std::path::Path::new(settings)
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap()
        .display()
        .to_string();
    assert!(
        args.windows(3)
            .any(|bind| bind[0] == "--bind" && bind[1] == hook_files && bind[2] == hook_files),
        "the directory of the settings and hook files the run names is not mounted: {args:?}"
    );
    let binding = initialize_claude_runtime(&next).unwrap();
    binding.state.child.stop();
}

#[test]
fn the_next_program_reads_on_from_the_hook_events_the_first_one_read() {
    crate::test_support::isolated_env_test!();
    let (_stub, request) = stub_claude();
    let (run, _first_program_watch) = hand_over_a_running_turn(
        &request,
        |run, state| {
            // The prompt hook reported the context the first program sent; it read the report.
            std::fs::write(
                &run.pty_env()["CHARIOX_CLAUDE_NATIVE_EVENTS"],
                "{\"hook_event_name\":\"CharioxContextDelivered\"}\n",
            )
            .unwrap();
            let read = drain_claude_events(run, state).unwrap();
            assert!(
                read.hook_context_delivered,
                "the first program reads the receipt"
            );
        },
        |_| {},
    );
    let next = claim_in_the_next_program(request, &run);
    let (adopted_turn, own_turn, asked) = finish_the_turn_and_run_claudes_own_turn(&next);
    assert!(
        adopted_turn
            .iter()
            .all(|batch| !batch.hook_context_delivered),
        "the next program reports again a receipt the first one read"
    );
    assert_claudes_own_turn_answered(&own_turn, asked);
}

/// A swap that comes before the next program claims a handed-over process hands it over again:
/// the program after it adopts the same process, under the same run and tool token, and the turn
/// ends with its answer.
#[test]
fn a_handed_over_claude_turn_goes_over_a_second_swap_before_its_claim() {
    crate::test_support::isolated_env_test!();
    let (_stub, request) = stub_claude();
    let request = request.with_agent_id("agent-swapped-twice");
    let (run, _first_program_watch) = hand_over_a_running_turn(&request, |_, _| {}, |_| {});

    // The next program is replaced before its recovery claims the process.
    crate::hot_reload::pass_prepared_to_next_program_for_tests(
        crate::hot_reload::PreparedForTests::new(),
    );
    assert!(
        crate::hot_reload::is_handed_over_run(run.id()),
        "the process goes over the second swap under its run"
    );
    assert_eq!(
        crate::hot_reload::unclaimed_run_for_agent(run.session_id(), "agent-swapped-twice")
            .map(|unclaimed| unclaimed.id().to_string()),
        Some(run.id().to_string()),
        "the agent's run (the one a lease and the process's tool calls name) goes over with it"
    );

    let next = claim_in_the_next_program(request, &run);
    let (adopted_turn, own_turn, asked) = finish_the_turn_and_run_claudes_own_turn(&next);
    assert!(
        adopted_turn
            .iter()
            .any(|batch| prints(batch, "I'll reply when it finishes.")),
        "the turn that ran across both swaps ends with its answer"
    );
    assert_claudes_own_turn_answered(&own_turn, asked);
}

/// A leased agent's Claude turn, running when the worker is replaced: the next program restores
/// the lease, and the process went over with it.
struct LeasedTurnAcrossASwap {
    app: crate::app::DaemonApp,
    config: crate::config::DaemonConfig,
    lease_id: String,
    session_id: String,
    agent_id: String,
    run: RuntimeProviderRun,
    request: LaunchProviderRequest,
    pid: u32,
    fds: [std::os::fd::RawFd; 3],
    stub: TestWorktree,
    _first_program_watch: std::sync::mpsc::Sender<()>,
}

fn a_leased_claude_turn_across_a_swap(worker: &str) -> LeasedTurnAcrossASwap {
    a_leased_claude_turn_across_a_swap_with(worker, None)
}

/// As `a_leased_claude_turn_across_a_swap`, with Claude starting the shell command `child`
/// (`stub_claude_with_child`); the command writes its pid to `{dir}/ready` once it is set up, and
/// the swap waits for that.
fn a_leased_claude_turn_across_a_swap_with(
    worker: &str,
    child: Option<&str>,
) -> LeasedTurnAcrossASwap {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.daemon_id = worker.into();
    config.accept_remote_leases = true;
    let mut app = crate::app::DaemonApp::bootstrap(config.clone()).expect("worker bootstrap");
    let lease = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "home-kernel",
            "session-home",
            "agent-home",
            false,
            "user-home",
        )
        .expect("the home leases the worker");
    let leased = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("the home leases an agent");
    let (stub, mut request) = child.map_or_else(stub_claude, stub_claude_with_child);
    request.session_id = leased.backing_session_id.clone();
    let request = request.with_agent_id(leased.backing_agent_id.clone());
    let (run, state) = a_running_turn(&request, |_, _| {});
    if child.is_some() {
        read_pid(stub.path(), "ready");
    }

    let first_program_watch = crate::runtime::process_resources::pause_sampling_for_key(run.id());
    let prepared = crate::hot_reload::PreparedForTests::new();
    let handover = hand_over_claude_runtime(state).expect("a running turn is handed over");
    let (pid, fds) = (handover.pid(), handover.fds());
    crate::hot_reload::hand_over_claude(&run, handover);
    app.shutdown_cleanup()
        .expect("the worker stops for the hot reload");
    drop(app);
    crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
    let app = crate::app::DaemonApp::bootstrap(config.clone()).expect("the next program starts");
    crate::app::daemon_lifecycle::adopt_handed_over_clients(&app);
    assert!(
        crate::hot_reload::provider_handed_over(
            &leased.backing_session_id,
            &leased.backing_agent_id
        ),
        "the process goes over with the leased agent"
    );
    LeasedTurnAcrossASwap {
        app,
        config,
        lease_id: lease.id,
        session_id: leased.backing_session_id,
        agent_id: leased.backing_agent_id,
        run,
        request,
        pid,
        fds,
        stub,
        _first_program_watch: first_program_watch,
    }
}

/// The worker is replaced again before its recovery ran: what it holds for the lease goes over
/// through the handover document alone, and the next program restores the lease.
fn swap_again(turn: LeasedTurnAcrossASwap) -> LeasedTurnAcrossASwap {
    let prepared = crate::hot_reload::PreparedForTests::new();
    let mut app = turn.app;
    app.shutdown_cleanup()
        .expect("the worker stops for the next hot reload");
    drop(app);
    crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
    let app =
        crate::app::DaemonApp::bootstrap(turn.config.clone()).expect("the next program starts");
    crate::app::daemon_lifecycle::adopt_handed_over_clients(&app);
    LeasedTurnAcrossASwap { app, ..turn }
}

/// The pid a stub's child wrote to `name` in `dir`, once it is there.
fn read_pid(dir: &std::path::Path, name: &str) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(pid) = std::fs::read_to_string(dir.join(name))
            .ok()
            .filter(|text| text.ends_with('\n'))
            .and_then(|text| text.trim().parse().ok())
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "the stub's child never wrote {name}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The state letter and parent of a process, while it is there.
#[cfg(target_os = "linux")]
fn process_state(pid: u32) -> Option<(char, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(") ")?.1.split_whitespace();
    let state = fields.next()?.chars().next()?;
    Some((state, fields.next()?.parse().ok()?))
}

/// Whether a process runs: there and not a zombie.
#[cfg(target_os = "linux")]
fn running(pid: u32) -> bool {
    process_state(pid).is_some_and(|(state, _)| state != 'Z')
}

fn process_exists(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Row 832 review: the lease a swap restores owns the Claude process that went over for its agent.
/// The home releases the lease before recovery claims the process: the release ends the process,
/// and the next swap carries neither it nor its run.
#[test]
fn a_lease_released_before_its_claim_ends_its_handed_over_claude_turn() {
    crate::test_support::isolated_env_test!();
    let LeasedTurnAcrossASwap {
        mut app,
        lease_id,
        session_id,
        agent_id,
        run,
        pid,
        ..
    } = a_leased_claude_turn_across_a_swap("lease-claude-swap-worker");

    // The home releases the lease before recovery claims the process.
    crate::app::RemoteLeaseRuntime::new(&mut app)
        .destroy_execution_lease(&lease_id)
        .expect("the home releases the lease");
    let alive_after_release = process_exists(pid);

    // The program is replaced again before its recovery ran.
    let prepared = crate::hot_reload::PreparedForTests::new();
    app.shutdown_cleanup()
        .expect("the worker stops for the second hot reload");
    drop(app);
    crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
    let carried = crate::hot_reload::is_handed_over_run(run.id())
        || crate::hot_reload::provider_handed_over(&session_id, &agent_id)
        || crate::hot_reload::unclaimed_run_for_agent(&session_id, &agent_id).is_some();
    crate::hot_reload::end_unclaimed_providers();

    assert!(
        !alive_after_release,
        "releasing the lease ends its handed-over process"
    );
    assert!(
        !carried,
        "the next swap carries neither the released lease's process nor its run"
    );
}

/// Row 832 review: a release whose stop fails reports the failure and keeps the cleanup in its
/// provider phase; the process retires with its descriptors (no launch adopts it): the home's retry
/// of the release ends the process, and only then the release succeeds.
#[test]
fn a_lease_release_whose_stop_fails_keeps_its_handed_over_claude_turn_for_the_retry() {
    crate::test_support::isolated_env_test!();
    let mut turn = a_leased_claude_turn_across_a_swap("lease-claude-stop-worker");

    // The process refuses its kill, as one another user owns does.
    crate::runtime::owned_process_signals::refuse_kill_for_tests(turn.pid, true);
    let failed =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    crate::runtime::owned_process_signals::refuse_kill_for_tests(turn.pid, false);
    let alive_after_failure = process_exists(turn.pid);
    let adoptable = crate::hot_reload::provider_handed_over(&turn.session_id, &turn.agent_id);
    // SAFETY: F_GETFD only asks whether the descriptor is open.
    let fds_open = turn
        .fds
        .iter()
        .all(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } != -1);

    let retried =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    let alive_after_retry = process_exists(turn.pid);
    let kept_after_retry =
        crate::hot_reload::provider_handed_over(&turn.session_id, &turn.agent_id);
    if alive_after_retry {
        // SAFETY: the test's own child, by the pid the handover recorded.
        unsafe { libc::kill(turn.pid as libc::pid_t, libc::SIGKILL) };
    }
    crate::hot_reload::end_unclaimed_providers();

    assert!(
        failed.is_err(),
        "a release whose stop fails reports the failure"
    );
    assert!(
        alive_after_failure && !adoptable && fds_open,
        "the process retires with its descriptors for the retry, and no launch adopts it \
         (alive {alive_after_failure}, adoptable {adoptable}, descriptors open {fds_open})"
    );
    retried.expect("the home's retry releases the lease");
    assert!(
        !alive_after_retry && !kept_after_retry,
        "the retry ends the process and the lease's run (alive {alive_after_retry}, kept {kept_after_retry})"
    );
}

/// Row 832 review (r9): a release whose stop fails, then a swap before the home retries it. The
/// retiring process goes over as a retirement: after the swap no launch adopts it (the agent's next
/// provider is a fresh one), and the home's retry of the release ends it.
#[cfg(target_os = "linux")]
#[test]
fn a_lease_release_whose_stop_fails_is_retried_after_a_swap_and_ends_the_process() {
    crate::test_support::isolated_env_test!();
    let mut turn = a_leased_claude_turn_across_a_swap("lease-claude-stop-swap-worker");

    // The process refuses its kill, as one another user owns does, until after the swap.
    crate::runtime::owned_process_signals::refuse_kill_for_tests(turn.pid, true);
    let failed =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    let mut turn = swap_again(turn);
    crate::hot_reload::end_unclaimed_providers();
    let adoptable = crate::hot_reload::provider_handed_over(&turn.session_id, &turn.agent_id);
    let next = ProviderProcessService::new()
        .start_run_provider_only(turn.request.clone())
        .expect("the agent's next prompt gets a provider")
        .run()
        .clone();
    let binding = initialize_claude_runtime(&next).unwrap();
    let provider_pid = binding.state.child.id();
    binding.state.child.stop();
    crate::runtime::owned_process_signals::refuse_kill_for_tests(turn.pid, false);

    let retried =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    let alive_after_retry = running(turn.pid);
    if alive_after_retry {
        // SAFETY: the test's own child, by the pid the handover recorded.
        unsafe { libc::kill(turn.pid as libc::pid_t, libc::SIGKILL) };
    }
    crate::hot_reload::end_unclaimed_providers();

    assert!(
        failed.is_err(),
        "a release whose stop fails reports the failure"
    );
    assert!(
        !adoptable && provider_pid != turn.pid,
        "no launch adopts the retiring process after the swap (adoptable {adoptable}, \
         next provider {provider_pid}, retiring {})",
        turn.pid
    );
    retried.expect("the home's retry releases the lease");
    assert!(
        !alive_after_retry,
        "the retry after the swap ends the retiring process"
    );
}

/// Row 832 review (r9): a process of the lease's handed-over tree leaves the tree after the swap:
/// it runs in a session of its own and its parent, a shell, exits, so init adopts it. The worker
/// is replaced once more before the release. The release still ends it: the program that took the
/// process in recorded the tree, and the next one received that record with the process.
#[cfg(target_os = "linux")]
#[test]
fn a_lease_release_ends_a_handed_over_process_that_left_its_tree() {
    crate::test_support::isolated_env_test!();
    let turn = a_leased_claude_turn_across_a_swap_with(
        "lease-claude-reparent-worker",
        Some(
            "setsid sleep 600 & echo $! > {dir}/descendant; echo $$ > {dir}/parent; \
             echo $$ > {dir}/ready; wait",
        ),
    );
    let descendant = read_pid(turn.stub.path(), "descendant");
    let parent = read_pid(turn.stub.path(), "parent");
    // SAFETY: the stub's own shell, by the pid it wrote.
    unsafe { libc::kill(parent as libc::pid_t, libc::SIGKILL) };
    let deadline = Instant::now() + Duration::from_secs(20);
    while process_state(descendant).is_some_and(|(_, ppid)| ppid == parent) {
        assert!(
            Instant::now() < deadline,
            "the descendant is never re-parented"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut turn = swap_again(turn);

    let released =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    let descendant_running = running(descendant);
    let root_running = running(turn.pid);
    if descendant_running {
        // SAFETY: the test's own leftover, by the pid it wrote.
        unsafe { libc::kill(descendant as libc::pid_t, libc::SIGKILL) };
    }
    crate::hot_reload::end_unclaimed_providers();

    released.expect("the home releases the lease");
    assert!(
        !descendant_running && !root_running,
        "the release ends every process of the handed-over tree, the one that left it too \
         (descendant running {descendant_running}, root running {root_running})"
    );
}

/// Row 832 review (r9): the root of the lease's handed-over tree is reaped elsewhere while its
/// child runs on: this program's wait for the root fails (no child of its own any more). That
/// failed wait is not the tree's end: the release ends the child the tree holds.
#[cfg(target_os = "linux")]
#[test]
fn a_lease_release_whose_wait_for_the_root_fails_still_ends_the_rest_of_its_tree() {
    crate::test_support::isolated_env_test!();
    let mut turn = a_leased_claude_turn_across_a_swap_with(
        "lease-claude-wait-worker",
        Some("echo $$ > {dir}/descendant; echo $$ > {dir}/ready; exec sleep 600"),
    );
    let descendant = read_pid(turn.stub.path(), "descendant");
    // Something other than the stop reaps the root.
    let mut status = 0;
    // SAFETY: the test's own child, by the pid the handover recorded.
    unsafe {
        libc::kill(turn.pid as libc::pid_t, libc::SIGKILL);
        libc::waitpid(turn.pid as libc::pid_t, &mut status, 0);
    }

    let released =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    let descendant_running = running(descendant);
    if descendant_running {
        // SAFETY: the test's own leftover, by the pid it wrote.
        unsafe { libc::kill(descendant as libc::pid_t, libc::SIGKILL) };
    }
    crate::hot_reload::end_unclaimed_providers();

    released.expect("the home releases the lease");
    assert!(
        !descendant_running,
        "a failed wait for the root does not end the release before the rest of its tree"
    );
}

/// Row 832 review (r9): recovery ends the restored lease's process it did not resume, and that
/// stop fails after it froze the process (its kill is refused). The process retires: the agent's
/// next prompt gets a fresh provider under the lease's run, not the frozen process, and completes;
/// the lease's release ends the retiring process once its kill goes through.
#[cfg(target_os = "linux")]
#[test]
fn a_process_whose_end_of_recovery_stop_fails_retires_and_the_next_prompt_gets_a_fresh_provider() {
    crate::test_support::isolated_env_test!();
    let mut turn = a_leased_claude_turn_across_a_swap("lease-claude-retire-worker");
    crate::runtime::owned_process_signals::refuse_kill_for_tests(turn.pid, true);
    crate::hot_reload::end_unclaimed_providers();
    let frozen = process_state(turn.pid).is_some_and(|(state, _)| state == 'T');

    let next = ProviderProcessService::new()
        .start_run_provider_only(turn.request.clone())
        .expect("the agent's next prompt gets a provider")
        .run()
        .clone();
    let mut binding = initialize_claude_runtime(&next).unwrap();
    let provider_pid = binding.state.child.id();
    let fresh = provider_pid != turn.pid;
    if fresh {
        submit_claude_prompt(&next, &mut binding.state, &envelope("the next prompt")).unwrap();
        drain_until(
            &next,
            &mut binding.state,
            "the next prompt's turn",
            |batch| prints(batch, "STARTED"),
        );
        write_json_line(&mut binding.state.stdin, &json!({ "release": true })).unwrap();
        drain_until(
            &next,
            &mut binding.state,
            "the end of the next prompt's turn",
            |batch| batch.prompt_completed,
        );
    }
    crate::runtime::owned_process_signals::refuse_kill_for_tests(turn.pid, false);
    binding.state.child.stop();

    let released =
        crate::app::RemoteLeaseRuntime::new(&mut turn.app).destroy_execution_lease(&turn.lease_id);
    let retiring_running = running(turn.pid);
    if retiring_running {
        // SAFETY: the test's own child, by the pid the handover recorded.
        unsafe { libc::kill(turn.pid as libc::pid_t, libc::SIGKILL) };
    }
    crate::hot_reload::end_unclaimed_providers();

    assert!(frozen, "the failed stop left the process frozen");
    assert_eq!(
        next.id(),
        turn.run.id(),
        "the next provider runs under the lease's run"
    );
    assert!(
        fresh,
        "the next prompt gets a fresh provider, not the retiring process {provider_pid}"
    );
    released.expect("the release ends the retiring process");
    assert!(!retiring_running, "the release ends the retiring process");
}
