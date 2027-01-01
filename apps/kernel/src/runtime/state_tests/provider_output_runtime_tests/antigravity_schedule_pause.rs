// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3051: Antigravity `continuation-paused` timer-only handover and full-kernel lifecycle
//! coverage across all 8 required scenarios (each RED before the repair except the Row 2252
//! control with a real running command).

use super::child_finished::team_with;
use super::*;
use crate::durable_state::agent_lifecycle::{
    AgentWake, ExecutionState, InboxEvent, Operation, Outcome,
};
use crate::provider::antigravity_runtime::{
    abort_antigravity_turn, attach_antigravity_steer_hooks, drain_antigravity_events,
    initialize_antigravity_runtime, submit_antigravity_prompt, ANTIGRAVITY_STEER_HOOK_DIR_ENV,
};
use crate::runtime::projection::AgentWaitKind;
use crate::session::unix_epoch_ms;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn run_steer_hook(hook_root: &Path, payload: &[u8]) -> serde_json::Value {
    let mut hook_child = Command::new("node")
        .arg("./chariox-steer-hook.mjs")
        .current_dir(hook_root.join(".agents"))
        .env(ANTIGRAVITY_STEER_HOOK_DIR_ENV, hook_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn steer hook");
    hook_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(payload)
        .unwrap();
    let out = hook_child.wait_with_output().expect("hook output");
    assert!(
        out.status.success(),
        "steer hook failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(stdout.trim()).unwrap_or_else(|_| serde_json::json!({}))
}

fn non_final_stop_payload() -> &'static [u8] {
    br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#
}

struct MockAgyHarness {
    run: crate::provider::RuntimeProviderRun,
    binding: crate::provider::antigravity_runtime::AntigravityRuntimeBinding,
    hook_root: PathBuf,
    _dir: crate::test_temp_dir::TestTempDir,
}

fn start_mock_antigravity(
    run_id: &str,
    room_id: &str,
    name: &str,
    prompt_body_py: &str,
) -> MockAgyHarness {
    let dir = crate::test_temp_dir::TestTempDir::new(name);
    let script = dir.path().join(format!("mock-{name}.py"));
    let body = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-{name}-1"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method")
    params = msg.get("params") or {{}}
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"protocolVersion": 1, "agentCapabilities": {{"loadSession": True}}}}}})
    elif method in ("session/new", "session/resume"):
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
{prompt_body_py}
"#,
    );
    std::fs::write(&script, body).expect("write mock acp script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod mock acp script");
    }

    let request = crate::provider::LaunchProviderRequest::new(
        room_id,
        "antigravity",
        "antigravity",
        "default",
        "",
    )
    .with_working_directory(dir.path().to_path_buf())
    .with_execution_mode(crate::provider::AgentExecutionMode::Build)
    .with_permission_level(crate::provider::AgentPermissionLevel::Yolo);
    let mut launch = crate::provider::ProviderLaunchResult {
        endpoint_mode: crate::provider::AgentEndpointMode::Managed,
        process_label: "antigravity:acp".to_string(),
        pty_target: None,
        pty_program: Some(script.display().to_string()),
        pty_args: Vec::new(),
        pty_env: std::collections::BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: Some(dir.path().to_path_buf()),
        structured_endpoint: Some("stdio://antigravity".to_string()),
    };
    let mut hook_guard = attach_antigravity_steer_hooks(&mut launch)
        .expect("attach steer hooks")
        .expect("hook root");
    let hook_root = hook_guard.path().to_path_buf();
    hook_guard.persist_for_launch();

    let run = crate::provider::RuntimeProviderRun::new(run_id, &request, launch);
    let mut binding = initialize_antigravity_runtime(&run).expect("init mock antigravity");
    let turn = crate::prompt_assembly::PromptEnvelope::new(
        "START_TURN",
        "",
        Vec::new(),
        Default::default(),
    );
    submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit prompt");
    MockAgyHarness {
        run,
        binding,
        hook_root,
        _dir: dir,
    }
}

async fn drain_until_text(
    runtime: &KernelRuntimeState,
    room: &str,
    run_id: &str,
    harness: &mut MockAgyHarness,
    needle: &str,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut saw = false;
    while std::time::Instant::now() < deadline && !saw {
        let batch = drain_antigravity_events(&harness.run, &mut harness.binding.state, None)
            .expect("drain");
        if batch.chunks.iter().any(|chunk| {
            chunk.kind == crate::terminal::TerminalOutputKind::ProviderOutput
                && String::from_utf8_lossy(&chunk.bytes).contains(needle)
        }) {
            saw = true;
        }
        if !batch.chunks.is_empty()
            || !batch.completions.is_empty()
            || batch.provider_activity
            || batch.prompt_completed
        {
            runtime
                .apply_owned_structured_output_batch(room, run_id, Vec::new(), batch)
                .await
                .unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(saw, "timed out waiting for provider output `{needle}`");
}

async fn finish_settled_antigravity_batch(
    runtime: &KernelRuntimeState,
    room: &str,
    agent: &str,
    prompt: &crate::session::PromptQueueItem,
    run_id: &str,
    batch: crate::provider::ProviderPromptSignalBatch,
) {
    assert!(
        batch.prompt_completed,
        "timer-only continuation pause must settle immediately without waiting 5 s"
    );
    assert!(batch.terminal_failure.is_none());
    assert!(batch.notices.is_empty());
    runtime
        .apply_owned_structured_output_batch(room, run_id, Vec::new(), batch)
        .await
        .unwrap();
    runtime
        .owned
        .complete_local_prompt_without_advance(room, agent, Some(run_id))
        .unwrap();
    let settlement = runtime
        .owned
        .settle_agent_task(room, agent, prompt, run_id, false)
        .unwrap();
    runtime
        .finish_agent_task_settlement(settlement, prompt)
        .await
        .unwrap();
}

fn arm_watched_process(
    runtime: &KernelRuntimeState,
    task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    wake_id: &str,
    label: &str,
) -> AgentWake {
    let now = unix_epoch_ms();
    let wake = AgentWake {
        id: wake_id.to_string(),
        task_id: task.task_id.clone(),
        room_id: task.room_id.clone(),
        agent_id: task.agent_id.clone(),
        kind: "process".to_string(),
        label: label.to_string(),
        state: "starting".to_string(),
        registration_id: format!("completion-{wake_id}"),
        created_at_ms: now,
        verified_at_ms: Some(now),
        next_due_ms: None,
        interval_ms: None,
        summary: String::new(),
        detail: serde_json::json!({}),
        command: vec!["sleep".into(), "60".into()],
        match_text: None,
        matched_at_ms: None,
        pid: Some(42_424),
        exit_code: None,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
    };
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CreateWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: wake.clone(),
        })
        .expect("create watched process wake");
    wake
}

fn assert_no_visible_notice_or_card(runtime: &KernelRuntimeState, room_id: &str, agent_id: &str) {
    let room = runtime.owned.session_store.get_session(room_id).unwrap();
    assert!(
        room.active_interactions().is_empty(),
        "no card or interaction may appear for the person: {:?}",
        room.active_interactions()
    );
    let history = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(room_id, Some(agent_id))
        .unwrap();
    for entry in &history {
        if entry.kind == crate::history::SessionHistoryEntryKind::Notice {
            assert!(
                !entry.text.contains("Kernel:")
                    && !entry.text.contains("schedule")
                    && !entry.text.contains("timer")
                    && !entry.text.contains("Antigravity"),
                "no visible notice line may appear for the person: {entry:?}"
            );
        }
    }
}

/// Test 1: `schedule + yield` — non-final Stop bounces once; if still parked, settles immediately
/// (0 ms wait) with zero visible notice, hands over the timer, enters `Waiting`, and keeps the
/// timer alongside the yielded watched source.
#[tokio::test]
async fn row3051_test1_schedule_and_yield_bounces_once_then_parks_silently() {
    let team = team_with("row3051-t1-sched-yield", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let proc_wake = arm_watched_process(&team.runtime, &team.task, "wake-proc-t1", "build-job");
    let now = unix_epoch_ms();
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Yield {
            task: team.task.task_id.clone(),
            prompt: team.task.prompt_id.clone(),
            registrations: vec![proc_wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 30 * 60_000),
            reason: "waiting for build-job".into(),
            now,
        })
        .expect("yield on watched process");

    let mut agy = start_mock_antigravity(
        &team.child_run,
        &team.room,
        "t1-sched-yield",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t1", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 600, "Prompt": "check build progress"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t1", "status": "completed", "rawOutput": {"taskId": "sched-task-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T1"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(
        &team.runtime,
        &team.room,
        &team.child_run,
        &mut agy,
        "PARKING_T1",
    )
    .await;

    // First non-final Stop must bounce ONCE (`decision: "continue"`).
    let first_stop = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    assert_eq!(
        first_stop
            .get("decision")
            .and_then(serde_json::Value::as_str),
        Some("continue"),
        "first non-final Stop after schedule+yield must bounce once, got: {first_stop}"
    );
    assert!(!agy.hook_root.join("continuation-paused").exists());

    // Model still parks: second non-final Stop allows and marks `continuation-paused`.
    let second_stop = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    assert_eq!(
        second_stop
            .get("decision")
            .and_then(serde_json::Value::as_str),
        Some("allow"),
        "second non-final Stop must not loop: {second_stop}"
    );
    assert!(agy.hook_root.join("continuation-paused").exists());

    // Next drain settles IMMEDIATELY (0 ms wait, no 5 s grace), retires the ACP child, and emits
    // zero notices/failures.
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    assert!(agy.binding.state.exit_reported);

    finish_settled_antigravity_batch(
        &team.runtime,
        &team.room,
        &team.child,
        &team.child_prompt,
        &team.child_run,
        settle_batch,
    )
    .await;

    let tasks = team
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap();
    let settled = tasks
        .iter()
        .find(|t| t.task_id == team.task.task_id)
        .unwrap();
    assert_eq!(settled.state, ExecutionState::Waiting);

    let wakes = team
        .runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&team.room), Some(&team.child))
        .unwrap();
    let timer = wakes
        .iter()
        .find(|w| w.kind == "timer" && w.state == "scheduled")
        .expect("handed-over timer must be armed in SQLite");
    assert_eq!(timer.label, "check build progress");
    assert_eq!(timer.detail["prompt"], "check build progress");
    assert_no_visible_notice_or_card(&team.runtime, &team.room, &team.child);
}

/// Test 2: `schedule without yield` — settles silently into `Waiting` showing the timer label in
/// Room liveness, fires ONCE with the exact prompt words, and never double-fires.
#[tokio::test]
async fn row3051_test2_schedule_without_yield_parks_in_waiting_silently_and_fires_once() {
    let team = team_with("row3051-t2-sched-only", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let mut agy = start_mock_antigravity(
        &team.child_run,
        &team.room,
        "t2-sched-only",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t2", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 1800, "Prompt": "follow up on release train"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t2", "status": "completed", "rawOutput": {"taskId": "sched-task-2"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T2"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(
        &team.runtime,
        &team.room,
        &team.child_run,
        &mut agy,
        "PARKING_T2",
    )
    .await;

    let first_stop = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    assert_eq!(
        first_stop
            .get("decision")
            .and_then(serde_json::Value::as_str),
        Some("continue")
    );
    let second_stop = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    assert_eq!(
        second_stop
            .get("decision")
            .and_then(serde_json::Value::as_str),
        Some("allow")
    );

    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    finish_settled_antigravity_batch(
        &team.runtime,
        &team.room,
        &team.child,
        &team.child_prompt,
        &team.child_run,
        settle_batch,
    )
    .await;

    let tasks = team
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.room), Some(&team.child))
        .unwrap();
    let settled = tasks
        .iter()
        .find(|t| t.task_id == team.task.task_id)
        .unwrap();
    assert_eq!(settled.state, ExecutionState::Waiting);
    let wait = settled.wait.as_ref().expect("auto-yielded wait");
    let wakes = team
        .runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&team.room), Some(&team.child))
        .unwrap();
    assert_eq!(wakes.len(), 1);
    let timer = &wakes[0];
    assert_eq!(timer.kind, "timer");
    assert_eq!(timer.state, "scheduled");
    assert_eq!(timer.label, "follow up on release train");
    let due_ms = timer.next_due_ms.expect("due time");
    assert!(
        wait.deadline_ms.unwrap() > due_ms,
        "wait deadline must outlast the handed-over timer"
    );

    // Room shows Waiting with the timer's label and ZERO visible notices/cards.
    assert_no_visible_notice_or_card(&team.runtime, &team.room, &team.child);
    let room = team.runtime.owned.session_snapshot(&team.room).unwrap();
    let activity = team
        .runtime
        .agent_activity_for_session_at(&room, None, unix_epoch_ms());
    let waiting_on = activity[&team.child]
        .liveness
        .waiting_on
        .as_ref()
        .expect("Room must show Waiting with timer label");
    assert_eq!(waiting_on.kind, AgentWaitKind::Timer);
    assert_eq!(waiting_on.detail, "follow up on release train");
    assert_eq!(waiting_on.due_at_ms, Some(due_ms));

    // Fire at due_ms: woken ONCE with exact prompt words; firing again produces 0 extra wakes.
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due_ms })
        .unwrap();
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes {
            now: due_ms + 60_000,
        })
        .unwrap();
    let inbox = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap();
    let timer_events: Vec<_> = inbox.iter().filter(|e| e.source_id == timer.id).collect();
    assert_eq!(
        timer_events.len(),
        1,
        "agent must be woken exactly once: {timer_events:?}"
    );
    assert_eq!(
        timer_events[0].payload["public_answer"]["prompt"],
        "follow up on release train"
    );
}

/// Test 3: `schedule beside a real running command` — real background command stays untouched with
/// no bounce and no time limit (Row 2252), and urgent steers still get in (Row 2987).
#[tokio::test]
async fn row3051_test3_schedule_beside_real_running_command_stays_alive_and_accepts_steer() {
    let team = team_with("row3051-t3-real-bg", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let mut agy = start_mock_antigravity(
        &team.child_run,
        &team.room,
        "t3-real-bg",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cmd_t3", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "./long-build.sh", "WaitMsBeforeAsync": 500}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t3", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 600, "Prompt": "watchdog"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t3", "status": "completed", "rawOutput": {"taskId": "sched-task-3"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "REAL_BG_AND_SCHED"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(
        &team.runtime,
        &team.room,
        &team.child_run,
        &mut agy,
        "REAL_BG_AND_SCHED",
    )
    .await;

    // Non-final Stop must NOT bounce when a real background command is running beside `schedule`.
    let stop_out = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    assert_eq!(
        stop_out.get("decision").and_then(serde_json::Value::as_str),
        Some("allow"),
        "real running command beside schedule must not bounce: {stop_out}"
    );
    assert!(agy.hook_root.join("continuation-paused").exists());

    // Even after 11 minutes, the turn stays alive (not settled, no stall card).
    let paused_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain paused");
    assert!(
        !paused_batch.prompt_completed,
        "real running command beside schedule must never be cut"
    );
    assert!(paused_batch.terminal_failure.is_none());
    team.runtime
        .apply_owned_structured_output_batch(&team.room, &team.child_run, Vec::new(), paused_batch)
        .await
        .unwrap();

    // Row 2987: urgent steer still enters `pending/` cleanly and is claimed by PreInvocation.
    let steer = crate::prompt_assembly::PromptEnvelope::new(
        "URGENT_NOTE_BESIDE_CMD",
        "",
        Vec::new(),
        Default::default(),
    )
    .with_steering(true);
    submit_antigravity_prompt(&agy.run, &mut agy.binding.state, &steer)
        .expect("urgent steer must still be accepted while real command runs");
    let pre = run_steer_hook(&agy.hook_root, br#"{"hookEventName":"PreInvocation"}"#);
    assert!(
        pre.to_string().contains("URGENT_NOTE_BESIDE_CMD"),
        "PreInvocation must claim urgent steer while real command runs: {pre}"
    );
}

/// Test 4: `urgent message during the pause` — an urgent message arriving during the timer-only
/// pause is not stranded in the retiring child and starts the agent at once while keeping the
/// handed-over timer scheduled.
#[tokio::test]
async fn row3051_test4_urgent_message_during_schedule_pause_starts_agent_at_once() {
    let team = team_with("row3051-t4-urgent-msg", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let mut agy = start_mock_antigravity(
        &team.child_run,
        &team.room,
        "t4-urgent-msg",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t4", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 1800, "Prompt": "check later"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t4", "status": "completed", "rawOutput": {"taskId": "sched-task-4"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T4"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(
        &team.runtime,
        &team.room,
        &team.child_run,
        &mut agy,
        "PARKING_T4",
    )
    .await;

    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    assert!(agy.hook_root.join("continuation-paused").exists());

    // (a) Steer arriving right as the timer-only pause is settling must be rejected as unsubmitted
    // (never silently swallowed into the retiring child's `pending/`).
    let steer = crate::prompt_assembly::PromptEnvelope::new(
        "URGENT_WAKE_NOW",
        "",
        Vec::new(),
        Default::default(),
    )
    .with_steering(true);
    let err = submit_antigravity_prompt(&agy.run, &mut agy.binding.state, &steer)
        .expect_err("steer during timer-only pause must defer to immediate fresh turn");
    assert!(
        err.steer_was_refused() && err.steered_turn_ended(),
        "steer must stay unsubmitted so delivery starts a fresh turn immediately: {err}"
    );

    // Pause settles immediately into Waiting with the handed-over timer.
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    finish_settled_antigravity_batch(
        &team.runtime,
        &team.room,
        &team.child,
        &team.child_prompt,
        &team.child_run,
        settle_batch,
    )
    .await;

    // (b) An urgent message sent to the parked agent starts a turn AT ONCE without waiting for
    // the 30-minute timer, and the handed-over timer remains scheduled.
    let parent_task = team
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&team.room), Some(&team.parent))
        .unwrap()
        .pop()
        .expect("parent task");
    let urgent = InboxEvent {
        sequence: 0,
        room_id: team.room.clone(),
        agent_id: team.child.clone(),
        source_id: team.parent.clone(),
        occurrence_id: "urgent-t4".into(),
        kind: "message".into(),
        payload: serde_json::json!({"message": "urgent stop waiting and report"}),
        urgent: true,
        reply_requested: false,
        state: "pending".into(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: Some(unix_epoch_ms()),
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    };
    let Outcome::Event(sent) = team
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Send {
            task: parent_task.task_id,
            prompt: parent_task.prompt_id,
            event: urgent,
        })
        .unwrap()
    else {
        panic!("expected sent event");
    };
    team.runtime
        .deliver_agent_inbox(&team.room, &team.child)
        .await
        .unwrap();
    let (delivered, _) = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox_event(sent.sequence)
        .unwrap()
        .unwrap();
    assert_ne!(
        delivered.state, "pending",
        "urgent message must start the parked agent at once, not wait for the timer: {delivered:?}"
    );
    let wakes = team
        .runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&team.room), Some(&team.child))
        .unwrap();
    assert!(
        wakes
            .iter()
            .any(|w| w.kind == "timer" && w.state == "scheduled" && w.label == "check later"),
        "handed-over timer must survive the urgent-message turn: {wakes:?}"
    );
}

/// Test 5: `watched program ends during the pause` — finishing watched program wakes the agent at
/// once instead of sitting behind the native `schedule` timer, and the timer stays scheduled.
#[tokio::test]
async fn row3051_test5_watched_program_ending_during_schedule_pause_wakes_agent_at_once() {
    let team = team_with("row3051-t5-watched-proc", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let proc_wake = arm_watched_process(&team.runtime, &team.task, "wake-proc-t5", "cargo-test");
    let now = unix_epoch_ms();
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Yield {
            task: team.task.task_id.clone(),
            prompt: team.task.prompt_id.clone(),
            registrations: vec![proc_wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 30 * 60_000),
            reason: "waiting for cargo-test".into(),
            now,
        })
        .unwrap();

    let mut agy = start_mock_antigravity(
        &team.child_run,
        &team.room,
        "t5-watched-proc",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t5", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 1800, "Prompt": "30m check"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t5", "status": "completed", "rawOutput": {"taskId": "sched-task-5"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T5"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(
        &team.runtime,
        &team.room,
        &team.child_run,
        &mut agy,
        "PARKING_T5",
    )
    .await;

    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    finish_settled_antigravity_batch(
        &team.runtime,
        &team.room,
        &team.child,
        &team.child_prompt,
        &team.child_run,
        settle_batch,
    )
    .await;

    // Watched program finishes immediately: agent wakes AT ONCE!
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::SourceOutcome {
            room: team.room.clone(),
            source: proc_wake.id.clone(),
            occurrence: "exit-0".into(),
            success: true,
            public_answer: Some(serde_json::json!({"exit_code": 0})),
            now: unix_epoch_ms(),
        })
        .unwrap();
    team.runtime
        .deliver_agent_inbox(&team.room, &team.child)
        .await
        .unwrap();
    let inbox = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap();
    let proc_event = inbox
        .iter()
        .find(|e| e.source_id == proc_wake.id)
        .expect("watched process completion event");
    assert_ne!(
        proc_event.state, "pending",
        "finished watched program must wake the agent immediately: {proc_event:?}"
    );
    let wakes = team
        .runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&team.room), Some(&team.child))
        .unwrap();
    assert!(
        wakes
            .iter()
            .any(|w| w.kind == "timer" && w.state == "scheduled" && w.label == "30m check"),
        "handed-over timer must remain scheduled after watched program wake: {wakes:?}"
    );
}

/// Test 6: `two schedule calls` — both timers are preserved in order with their own due times and
/// prompts, and each fires exactly once.
#[tokio::test]
async fn row3051_test6_two_schedule_calls_both_handed_over_and_fire_once_each() {
    let team = team_with("row3051-t6-two-scheds", None, true).await;
    team.runtime.owned.note_prompt_started(&team.child_run);

    let mut agy = start_mock_antigravity(
        &team.child_run,
        &team.room,
        "t6-two-scheds",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_a", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 600, "Prompt": "first check"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_a", "status": "completed", "rawOutput": {"taskId": "sched-a"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_b", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 1200, "Prompt": "second check"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_b", "status": "completed", "rawOutput": {"taskId": "sched-b"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T6"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(
        &team.runtime,
        &team.room,
        &team.child_run,
        &mut agy,
        "PARKING_T6",
    )
    .await;

    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    finish_settled_antigravity_batch(
        &team.runtime,
        &team.room,
        &team.child,
        &team.child_prompt,
        &team.child_run,
        settle_batch,
    )
    .await;

    let mut timers: Vec<_> = team
        .runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&team.room), Some(&team.child))
        .unwrap()
        .into_iter()
        .filter(|w| w.kind == "timer")
        .collect();
    timers.sort_by_key(|w| w.next_due_ms.unwrap_or(0));
    assert_eq!(timers.len(), 2, "both schedule calls must be preserved");
    assert_eq!(timers[0].label, "first check");
    assert_eq!(timers[1].label, "second check");
    let due_1 = timers[0].next_due_ms.unwrap();
    let due_2 = timers[1].next_due_ms.unwrap();
    assert!(due_2 >= due_1 + 590_000, "due_1={due_1}, due_2={due_2}");

    // Fire at due_1: only first timer fires.
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due_1 })
        .unwrap();
    let inbox_1 = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap();
    assert_eq!(
        inbox_1
            .iter()
            .filter(|e| e.source_id == timers[0].id)
            .count(),
        1
    );
    assert_eq!(
        inbox_1
            .iter()
            .filter(|e| e.source_id == timers[1].id)
            .count(),
        0
    );

    // Fire at due_2: second timer fires once, first does not re-fire.
    team.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due_2 })
        .unwrap();
    let inbox_2 = team
        .runtime
        .owned
        .durable_state_store
        .agent_inbox(&team.room, &team.child, 0)
        .unwrap();
    let first_events: Vec<_> = inbox_2
        .iter()
        .filter(|e| e.source_id == timers[0].id)
        .collect();
    let second_events: Vec<_> = inbox_2
        .iter()
        .filter(|e| e.source_id == timers[1].id)
        .collect();
    assert_eq!(first_events.len(), 1);
    assert_eq!(second_events.len(), 1);
    assert_eq!(
        first_events[0].payload["public_answer"]["prompt"],
        "first check"
    );
    assert_eq!(
        second_events[0].payload["public_answer"]["prompt"],
        "second check"
    );
    assert_no_visible_notice_or_card(&team.runtime, &team.room, &team.child);
}

/// Test 7: `Stop pressed during the pause` — both before settlement (abort) and while parked in
/// `Waiting` leave zero orphan timers.
#[tokio::test]
async fn row3051_test7_stop_pressed_during_schedule_pause_leaves_no_orphan_timer() {
    // Part A: Stop pressed while paused BEFORE settlement.
    {
        let team = team_with("row3051-t7a-stop-pre", None, true).await;
        team.runtime.owned.note_prompt_started(&team.child_run);
        let mut agy = start_mock_antigravity(
            &team.child_run,
            &team.room,
            "t7a-stop-pre",
            r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t7a", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 900, "Prompt": "do not fire after abort"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t7a", "status": "completed", "rawOutput": {"taskId": "sched-7a"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T7A"}}}})
        time.sleep(30.0)"#,
        );
        drain_until_text(
            &team.runtime,
            &team.room,
            &team.child_run,
            &mut agy,
            "PARKING_T7A",
        )
        .await;

        abort_antigravity_turn(&agy.run, &mut agy.binding.state).expect("abort turn");
        team.runtime
            .owned
            .settle_agent_task(
                &team.room,
                &team.child,
                &team.child_prompt,
                &team.child_run,
                true,
            )
            .unwrap();
        let wakes = team
            .runtime
            .owned
            .durable_state_store
            .agent_wakes(Some(&team.room), Some(&team.child))
            .unwrap();
        assert!(
            wakes.is_empty(),
            "Stop before settlement must leave zero timers: {wakes:?}"
        );
    }

    // Part B: Stop pressed after settlement while parked in `Waiting`.
    {
        let team = team_with("row3051-t7b-stop-wait", None, true).await;
        team.runtime.owned.note_prompt_started(&team.child_run);
        let mut agy = start_mock_antigravity(
            &team.child_run,
            &team.room,
            "t7b-stop-wait",
            r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t7b", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 900, "Prompt": "do not fire after stop"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t7b", "status": "completed", "rawOutput": {"taskId": "sched-7b"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T7B"}}}})
        time.sleep(30.0)"#,
        );
        drain_until_text(
            &team.runtime,
            &team.room,
            &team.child_run,
            &mut agy,
            "PARKING_T7B",
        )
        .await;

        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let settle_batch =
            drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
        finish_settled_antigravity_batch(
            &team.runtime,
            &team.room,
            &team.child,
            &team.child_prompt,
            &team.child_run,
            settle_batch,
        )
        .await;

        let task = team
            .runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&team.room), Some(&team.child))
            .unwrap()
            .into_iter()
            .find(|t| t.task_id == team.task.task_id)
            .unwrap();
        assert_eq!(task.state, ExecutionState::Waiting);
        let timer = team
            .runtime
            .owned
            .durable_state_store
            .agent_wakes(Some(&team.room), Some(&team.child))
            .unwrap()
            .pop()
            .expect("handed-over timer");
        let due_ms = timer.next_due_ms.unwrap();

        // Owner presses Stop: cancels the waiting task and its timer wake.
        team.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::CancelTask {
                task: task.task_id.clone(),
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                revision: task.revision,
            })
            .unwrap();
        team.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::CancelWake {
                id: timer.id.clone(),
                task: task.task_id.clone(),
                prompt: None,
                pending: false,
            })
            .unwrap();
        team.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::FireWakes { now: due_ms })
            .unwrap();
        let cancelled_timer = team
            .runtime
            .owned
            .durable_state_store
            .agent_wakes(Some(&team.room), Some(&team.child))
            .unwrap()
            .into_iter()
            .find(|w| w.id == timer.id)
            .expect("cancelled timer record");
        assert_eq!(cancelled_timer.state, "cancelled");
        assert_eq!(
            cancelled_timer.fire_count, 0,
            "stopped timer must never fire: {cancelled_timer:?}"
        );
        let inbox = team
            .runtime
            .owned
            .durable_state_store
            .agent_inbox(&team.room, &team.child, 0)
            .unwrap();
        assert!(
            inbox.iter().all(|e| !(e.source_id == timer.id
                && matches!(e.kind.as_str(), "source_completed" | "timer_fired"))),
            "stopped timer must never emit a fire event: {inbox:?}"
        );
    }
}

/// Test 8: `kernel restarted during the pause` — cold restart on the same SQLite database keeps
/// the agent in `Waiting` with the handed-over timer label and fires it once with the exact words.
#[tokio::test]
async fn row3051_test8_kernel_restart_during_schedule_pause_preserves_waiting_and_fires_once() {
    let worktree = crate::test_support::TestWorktree::new("row3051-t8-restart");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
    let run_id = app
        .providers()
        .get_run_for_agent(&room_id, &agent_id)
        .expect("admitted provider run")
        .id()
        .to_string();
    let active_prompt = app
        .sessions()
        .get_session(&room_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .expect("admitted active prompt")
        .clone();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room_id.clone(),
            agent: agent_id.clone(),
            prompt: active_prompt.id().into(),
            run: Some(run_id.clone()),
            now: unix_epoch_ms(),
        })
        .unwrap();
    runtime.owned.note_prompt_started(&run_id);

    let mut agy = start_mock_antigravity(
        &run_id,
        &room_id,
        "t8-restart",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_t8", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 1800, "Prompt": "resume after reboot"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_t8", "status": "completed", "rawOutput": {"taskId": "sched-task-8"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PARKING_T8"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(&runtime, &room_id, &run_id, &mut agy, "PARKING_T8").await;

    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    finish_settled_antigravity_batch(
        &runtime,
        &room_id,
        &agent_id,
        &active_prompt,
        &run_id,
        settle_batch,
    )
    .await;

    // Simulate full kernel restart on the same durable SQLite state.
    drop(agy);
    drop(runtime);
    drop(app);
    let mut restarted_app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let restarted_run = restarted_app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &room_id,
                "dev-stub",
                "dev-stub",
                "default",
                "room-model",
            )
            .with_agent_id(&agent_id),
        )
        .unwrap();
    restarted_app.update_provider_run_projection(restarted_run);
    let restarted = owned_runtime_state(&Arc::new(Mutex::new(restarted_app))).await;

    let tasks = restarted
        .owned
        .durable_state_store
        .agent_tasks(Some(&room_id), Some(&agent_id))
        .unwrap();
    assert!(
        tasks.iter().any(|t| t.state == ExecutionState::Waiting),
        "task must remain Waiting after kernel restart: {tasks:?}"
    );
    let wakes = restarted
        .owned
        .durable_state_store
        .agent_wakes(Some(&room_id), Some(&agent_id))
        .unwrap();
    let timer = wakes
        .iter()
        .find(|w| w.kind == "timer" && w.state == "scheduled")
        .expect("handed-over timer must survive kernel restart");
    assert_eq!(timer.label, "resume after reboot");
    let due_ms = timer.next_due_ms.expect("due_ms");

    let room = restarted.owned.session_snapshot(&room_id).unwrap();
    let activity = restarted.agent_activity_for_session_at(&room, None, unix_epoch_ms());
    let waiting_on = activity[&agent_id]
        .liveness
        .waiting_on
        .as_ref()
        .expect("Room must still show Waiting with timer label after restart");
    assert_eq!(waiting_on.kind, AgentWaitKind::Timer);
    assert_eq!(waiting_on.detail, "resume after reboot");

    restarted
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due_ms })
        .unwrap();
    let inbox = restarted
        .owned
        .durable_state_store
        .agent_inbox(&room_id, &agent_id, 0)
        .unwrap();
    let fired: Vec<_> = inbox.iter().filter(|e| e.source_id == timer.id).collect();
    assert_eq!(fired.len(), 1);
    assert_eq!(
        fired[0].payload["public_answer"]["prompt"],
        "resume after reboot"
    );
}

/// Test 9 (Row 3051 repeating schedules via kernel's own `AgentTrigger` / `AgentSchedule`):
/// (a) Irregular 5-field cron (`0,20,45 * * * *`) with `MaxIterations = 3` hands over to an
///     `AgentTrigger` (`WorkflowScheduleTrigger::Cron`), preserves irregular gaps (20/25/15 min),
///     wakes the agent on firings 1, 2, and 3, and stops permanently after firing 3.
/// (b) Unlimited repeating cron handed over to `AgentTrigger` wakes the agent on firing 1, and
///     owner Stop ends the schedule permanently (zero further firings).
#[tokio::test]
async fn row3051_test9_repeating_irregular_cron_fires_1_2_3_and_stop_ends_it() {
    // Part A: irregular 5-field cron with MaxIterations = 3.
    {
        let worktree = crate::test_support::TestWorktree::new("row3051-t9-irregular-cron");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let room_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
        let run_id = app
            .providers()
            .get_run_for_agent(&room_id, &agent_id)
            .expect("admitted provider run")
            .id()
            .to_string();
        let active_prompt = app
            .sessions()
            .get_session(&room_id)
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .expect("admitted active prompt")
            .clone();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room_id.clone(),
                agent: agent_id.clone(),
                prompt: active_prompt.id().into(),
                run: Some(run_id.clone()),
                now: unix_epoch_ms(),
            })
            .unwrap();
        runtime.owned.note_prompt_started(&run_id);

        let mut agy = start_mock_antigravity(
            &run_id,
            &room_id,
            "t9-irregular",
            r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cron_irreg", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "0,20,45 * * * *", "MaxIterations": 3, "Prompt": "irregular heartbeat"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_cron_irreg", "status": "completed", "rawOutput": {"taskId": "cron-irreg-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "IRREG_PARKED"}}}})
        time.sleep(30.0)"#,
        );
        drain_until_text(&runtime, &room_id, &run_id, &mut agy, "IRREG_PARKED").await;

        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let settle_batch =
            drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
        finish_settled_antigravity_batch(
            &runtime,
            &room_id,
            &agent_id,
            &active_prompt,
            &run_id,
            settle_batch,
        )
        .await;

        // No one-shot timer wake; handed over to an AgentTrigger on the session.
        let wakes = runtime
            .owned
            .durable_state_store
            .agent_wakes(Some(&room_id), Some(&agent_id))
            .unwrap();
        assert!(
            wakes.is_empty(),
            "repeating cron must hand over to AgentTrigger, not one-shot wake: {wakes:?}"
        );
        let snap = runtime.owned.session_snapshot(&room_id).unwrap();
        assert_eq!(snap.agent_triggers().len(), 1);
        let trigger = &snap.agent_triggers()[0];
        let trigger_id = trigger.id().to_string();
        assert_eq!(trigger.prompt(), "irregular heartbeat");
        match trigger.source() {
            crate::session::AgentTriggerSource::Schedule {
                trigger: crate::session::WorkflowScheduleTrigger::Cron { expression, .. },
                repeat,
                max_runs,
                ..
            } => {
                assert_eq!(expression, "0 0,20,45 * * * *");
                assert_eq!(*repeat, crate::session::AgentTriggerRepeat::Every);
                assert_eq!(*max_runs, Some(3));
            }
            other => panic!("expected Cron AgentTrigger, got {other:?}"),
        }

        // Fire 1, 2, and 3 at their exact irregular cron times and verify each wakes the agent.
        let mut fire_times = Vec::new();
        for expected_firing in 1..=3u64 {
            let current = runtime
                .owned
                .session_snapshot(&room_id)
                .unwrap()
                .agent_triggers()
                .iter()
                .find(|t| t.id() == trigger_id)
                .cloned()
                .expect("trigger present");
            let due_ms = current.next_run_at_ms();
            fire_times.push(due_ms);
            runtime.fire_due_agent_triggers(due_ms).await;
            let s = runtime.owned.session_snapshot(&room_id).unwrap();
            let active = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&s, &agent_id)
                .expect("cron firing must wake the agent");
            assert_eq!(active.agent_trigger_id(), Some(trigger_id.as_str()));
            assert_eq!(active.prompt(), "irregular heartbeat");
            let after = s
                .agent_triggers()
                .iter()
                .find(|t| t.id() == trigger_id)
                .unwrap();
            assert_eq!(after.fired(), expected_firing);
            runtime
                .owned
                .prompt_state_owner
                .complete_active_prompt_only(&s, &agent_id)
                .expect("finish fired turn");
        }
        // Irregular minute marks 0, 20, 45 guarantee unequal consecutive deltas (20m, 25m, or 15m).
        let delta_12 = fire_times[1] - fire_times[0];
        let delta_23 = fire_times[2] - fire_times[1];
        assert_ne!(
            delta_12, delta_23,
            "irregular cron 0,20,45 must produce unequal consecutive gaps: {fire_times:?}"
        );

        // After MaxIterations = 3, the trigger is done and never wakes again.
        let done_snap = runtime.owned.session_snapshot(&room_id).unwrap();
        let done_trigger = done_snap
            .agent_triggers()
            .iter()
            .find(|t| t.id() == trigger_id)
            .unwrap();
        assert!(done_trigger.done(), "trigger must be done after 3 firings");
        assert_eq!(
            runtime
                .owned
                .session_store
                .read()
                .next_scheduled_runtime_wake_at_ms(),
            None
        );
        runtime
            .fire_due_agent_triggers(fire_times[2] + 3_600_000)
            .await;
        let s = runtime.owned.session_snapshot(&room_id).unwrap();
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&s, &agent_id)
                .is_none(),
            "done repeating cron must not fire a 4th time"
        );
    }

    // Part B: unlimited repeating cron — Stop ends it (both idle between firings and across ticks).
    {
        let worktree = crate::test_support::TestWorktree::new("row3051-t9-cron-stop");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let room_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &room_id,
                "owner-cli",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
        let run_id = app
            .providers()
            .get_run_for_agent(&room_id, &agent_id)
            .expect("admitted provider run")
            .id()
            .to_string();
        let active_prompt = app
            .sessions()
            .get_session(&room_id)
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .expect("admitted active prompt")
            .clone();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: room_id.clone(),
                agent: agent_id.clone(),
                prompt: active_prompt.id().into(),
                run: Some(run_id.clone()),
                now: unix_epoch_ms(),
            })
            .unwrap();
        runtime.owned.note_prompt_started(&run_id);

        let mut agy = start_mock_antigravity(
            &run_id,
            &room_id,
            "t9-stop",
            r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cron_stop", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "*/5 * * * *", "Prompt": "stop me cron"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_cron_stop", "status": "completed", "rawOutput": {"taskId": "cron-stop-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "STOP_PARKED"}}}})
        time.sleep(30.0)"#,
        );
        drain_until_text(&runtime, &room_id, &run_id, &mut agy, "STOP_PARKED").await;

        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let settle_batch =
            drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
        finish_settled_antigravity_batch(
            &runtime,
            &room_id,
            &agent_id,
            &active_prompt,
            &run_id,
            settle_batch,
        )
        .await;

        // Firing 1 wakes the agent, then completes.
        let due1 = runtime
            .owned
            .session_snapshot(&room_id)
            .unwrap()
            .agent_triggers()[0]
            .next_run_at_ms();
        runtime.fire_due_agent_triggers(due1).await;
        let s1 = runtime.owned.session_snapshot(&room_id).unwrap();
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&s1, &agent_id)
            .is_some());
        runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&s1, &agent_id)
            .unwrap();

        // Owner presses Stop between firing 1 and firing 2.
        let recorded_before = runtime
            .owned
            .durable_state_store
            .handed_over_schedule_triggers(&room_id, &agent_id)
            .unwrap();
        let active_before = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&s1, &agent_id);
        assert_eq!(
            recorded_before.len(),
            1,
            "handed-over repeating trigger must be recorded for Stop cleanup"
        );
        assert!(
            active_before.is_none(),
            "agent must be idle before idle-Stop test: {active_before:?}"
        );
        let stop_req = crate::local::CancelActivePromptRequest {
            session_id: room_id.clone(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent_id.clone()),
            expected_prompt_id: None,
            expected_stop_ends: None,
        };
        let _ = runtime
            .cancel_parked_agent_task(&stop_req, &agent_id)
            .await
            .unwrap();

        let after_stop = runtime.owned.session_snapshot(&room_id).unwrap();
        assert!(
            after_stop.agent_triggers().is_empty(),
            "owner Stop must remove handed-over repeating schedule trigger; recorded_before={recorded_before:?}, remaining={:?}",
            after_stop.agent_triggers()
        );
        assert_eq!(
            runtime
                .owned
                .session_store
                .read()
                .next_scheduled_runtime_wake_at_ms(),
            None
        );
        runtime.fire_due_agent_triggers(due1 + 1_800_000).await;
        let s2 = runtime.owned.session_snapshot(&room_id).unwrap();
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&s2, &agent_id)
                .is_none(),
            "stopped repeating cron must never fire again"
        );
    }
}

/// Test 10 (Row 3051 full Mac live scenario on repeating cron):
/// Set a repeating cron (`50 * * * *`), end the turn -> agent shows `Waiting` (`AgentWaitKind::Timer`),
/// a message and a finished watched program both wake the agent immediately, the repeating cron
/// survives a cold kernel restart (still `Waiting` and still fires), and Stop removes it cleanly.
#[tokio::test]
async fn row3051_test10_repeating_cron_shows_waiting_wakes_on_message_and_process_survives_restart_and_stop_clears(
) {
    let worktree = crate::test_support::TestWorktree::new("row3051-t10-repeating-waiting");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let _attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            &room_id,
            "owner-cli",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
    let run_id = app
        .providers()
        .get_run_for_agent(&room_id, &agent_id)
        .expect("admitted provider run")
        .id()
        .to_string();
    let active_prompt = app
        .sessions()
        .get_session(&room_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .expect("admitted active prompt")
        .clone();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let Outcome::Task(task) = runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room_id.clone(),
            agent: agent_id.clone(),
            prompt: active_prompt.id().into(),
            run: Some(run_id.clone()),
            now: unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("expected Task from Begin");
    };
    runtime.owned.note_prompt_started(&run_id);
    let proc_wake = arm_watched_process(&runtime, &task, "wake-proc-t10", "watch-job");

    let mut agy = start_mock_antigravity(
        &run_id,
        &room_id,
        "t10-repeating-waiting",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cron_hourly", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "50 * * * *", "Prompt": "hourly status check"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_cron_hourly", "status": "completed", "rawOutput": {"taskId": "cron-hourly-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "HOURLY_PARKED"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(&runtime, &room_id, &run_id, &mut agy, "HOURLY_PARKED").await;

    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    finish_settled_antigravity_batch(
        &runtime,
        &room_id,
        &agent_id,
        &active_prompt,
        &run_id,
        settle_batch,
    )
    .await;

    // Watched program finishing wakes the agent immediately while repeating cron remains armed.
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::ProcessExited {
            id: proc_wake.id.clone(),
            exit_code: Some(0),
            tail: String::new(),
            now: unix_epoch_ms(),
        })
        .unwrap();
    runtime
        .deliver_agent_inbox(&room_id, &agent_id)
        .await
        .unwrap();
    let inbox = runtime
        .owned
        .durable_state_store
        .agent_inbox(&room_id, &agent_id, 0)
        .unwrap();
    let proc_event = inbox
        .iter()
        .find(|e| e.source_id == proc_wake.id)
        .expect("watched process completion event");
    assert_ne!(
        proc_event.state, "pending",
        "watched program exit must wake agent immediately: {proc_event:?}"
    );
    let after_proc = runtime.owned.session_snapshot(&room_id).unwrap();
    let proc_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&after_proc, &agent_id)
        .expect("watched program exit must start an active prompt")
        .clone();
    runtime
        .owned
        .complete_local_prompt_without_advance(&room_id, &agent_id, Some(&run_id))
        .unwrap();
    let proc_settlement = runtime
        .owned
        .settle_agent_task(&room_id, &agent_id, &proc_prompt, &run_id, false)
        .unwrap();
    runtime
        .finish_agent_task_settlement(proc_settlement, &proc_prompt)
        .await
        .unwrap();

    // Now only the handed-over repeating cron remains: agent must still show Waiting (Timer).
    let snap = runtime.owned.session_snapshot(&room_id).unwrap();
    assert!(
        snap.agent_is_waiting(&agent_id),
        "agent with handed-over repeating cron must show Waiting"
    );
    let activity = runtime.agent_activity_for_session_at(&snap, None, unix_epoch_ms());
    assert!(
        activity[&agent_id].waiting,
        "activity.waiting must be true for handed-over repeating cron: {:?}",
        activity[&agent_id]
    );
    let waiting_on = activity[&agent_id]
        .liveness
        .waiting_on
        .as_ref()
        .expect("waiting_on must be populated for handed-over repeating cron");
    assert_eq!(waiting_on.kind, AgentWaitKind::Timer);
    assert!(
        waiting_on.detail.contains("hourly status check"),
        "waiting_on.detail should describe the cron prompt: {:?}",
        waiting_on
    );
    assert!(waiting_on.due_at_ms.is_some());

    // Cold kernel restart: agent STILL shows Waiting and repeating cron still fires.
    drop(agy);
    drop(runtime);
    drop(app);
    let mut restarted_app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
    let restarted_attachment = crate::app::KernelSessionService::new(&mut restarted_app)
        .attach(crate::attachment::AttachRequest::new(
            &room_id,
            "owner-cli-restarted",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let restarted_run = restarted_app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &room_id,
                "dev-stub",
                "dev-stub",
                "default",
                "room-model",
            )
            .with_agent_id(&agent_id),
        )
        .unwrap();
    restarted_app.update_provider_run_projection(restarted_run);
    let restarted = owned_runtime_state(&Arc::new(Mutex::new(restarted_app))).await;

    let restarted_snap = restarted.owned.session_snapshot(&room_id).unwrap();
    assert!(
        restarted_snap.agent_is_waiting(&agent_id),
        "handed-over repeating cron must remain Waiting across kernel restart"
    );
    let restarted_activity =
        restarted.agent_activity_for_session_at(&restarted_snap, None, unix_epoch_ms());
    assert_eq!(
        restarted_activity[&agent_id]
            .liveness
            .waiting_on
            .as_ref()
            .map(|w| w.kind),
        Some(AgentWaitKind::Timer)
    );
    let due = restarted_snap.agent_triggers()[0].next_run_at_ms();
    restarted.fire_due_agent_triggers(due).await;
    let fired_snap = restarted.owned.session_snapshot(&room_id).unwrap();
    let fired_trigger = &fired_snap.agent_triggers()[0];
    assert_eq!(
        fired_trigger.fired(),
        1,
        "repeating cron must fire after kernel restart: {fired_trigger:?}"
    );
    assert_eq!(
        fired_trigger.last_outcome(),
        Some(crate::session::AgentTriggerOutcome::Started),
        "repeating cron firing must start the agent after kernel restart: {fired_trigger:?}"
    );
    assert_eq!(fired_trigger.last_error(), None);
    assert!(
        fired_trigger.next_run_at_ms() > due,
        "repeating cron must advance to next occurrence after firing: due={due}, next={}",
        fired_trigger.next_run_at_ms()
    );
    if let Some(fired_prompt) = restarted
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&fired_snap, &agent_id)
    {
        assert_eq!(fired_prompt.prompt(), "hourly status check");
        restarted
            .owned
            .complete_local_prompt_without_advance(&room_id, &agent_id, None)
            .unwrap();
    }

    // Owner Stop removes the repeating cron and clears Waiting.
    let stop_req = crate::local::CancelActivePromptRequest {
        session_id: room_id.clone(),
        attachment_id: restarted_attachment.id().to_string(),
        target_agent_id: Some(agent_id.clone()),
        expected_prompt_id: None,
        expected_stop_ends: None,
    };
    let _ = restarted
        .cancel_parked_agent_task(&stop_req, &agent_id)
        .await
        .unwrap();
    let stopped_snap = restarted.owned.session_snapshot(&room_id).unwrap();
    assert!(stopped_snap.agent_triggers().is_empty());
    assert!(
        !stopped_snap.agent_is_waiting(&agent_id),
        "owner Stop must clear Waiting after removing repeating cron"
    );
}

/// Test 11 (Row 3051 reviewer finding a — full kernel):
/// When an unclaimed urgent steer triggers `restart_antigravity_child` during a schedule-only
/// pause, both one-shot timers and repeating cron schedules armed before the pause are handed over
/// to the kernel BEFORE the child restarts, remain armed after the resumed turn completes normally,
/// and still fire.
#[tokio::test]
async fn row3051_test11_unclaimed_steer_resume_keeps_one_shot_and_cron_armed_and_firing() {
    let worktree = crate::test_support::TestWorktree::new("row3051-t11-unclaimed-steer-timers");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
    let run_id = app
        .providers()
        .get_run_for_agent(&room_id, &agent_id)
        .expect("admitted provider run")
        .id()
        .to_string();
    let active_prompt = app
        .sessions()
        .get_session(&room_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .expect("admitted active prompt")
        .clone();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: room_id.clone(),
            agent: agent_id.clone(),
            prompt: active_prompt.id().into(),
            run: Some(run_id.clone()),
            now: unix_epoch_ms(),
        })
        .unwrap();
    runtime.owned.note_prompt_started(&run_id);

    let mut agy = start_mock_antigravity(
        &run_id,
        &room_id,
        "t11-unclaimed-timers",
        r#"        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        if "START_TURN" in text:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_t11_oneshot", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 600, "Prompt": "survive steer oneshot"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_t11_oneshot", "status": "completed", "rawOutput": {"taskId": "t11-1"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_t11_cron", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "*/10 * * * *", "Prompt": "survive steer cron"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_t11_cron", "status": "completed", "rawOutput": {"taskId": "t11-2"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "T11_READY"}}}})
            time.sleep(30.0)
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "STEER_HANDLED:" + text}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#,
    );
    drain_until_text(&runtime, &room_id, &run_id, &mut agy, "T11_READY").await;

    // Simulate unclaimed urgent steer racing with continuation-paused.
    std::fs::write(agy.hook_root.join("continuation-paused"), b"1").unwrap();
    std::fs::write(
        agy.hook_root
            .join("pending")
            .join("00000000000000000099.json"),
        serde_json::to_vec(&serde_json::json!({
            "userMessage": "URGENT_MID_PAUSE",
            "systemMessage": null,
        }))
        .unwrap(),
    )
    .unwrap();

    // Drain triggers restart_antigravity_child + resume; apply_owned_structured_output_batch
    // arms the handed-over timers immediately without ending the resumed turn.
    let resume_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain resume");
    assert!(!resume_batch.prompt_completed);
    runtime
        .apply_owned_structured_output_batch(&room_id, &run_id, Vec::new(), resume_batch)
        .await
        .unwrap();

    // Let the resumed turn finish normally (`end_turn`).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut completed = false;
    while std::time::Instant::now() < deadline && !completed {
        let batch =
            drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain");
        let done = batch.prompt_completed;
        runtime
            .apply_owned_structured_output_batch(&room_id, &run_id, Vec::new(), batch)
            .await
            .unwrap();
        if done {
            completed = true;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(completed, "resumed turn must complete via end_turn");
    runtime
        .owned
        .complete_local_prompt_without_advance(&room_id, &agent_id, Some(&run_id))
        .unwrap();
    let settlement = runtime
        .owned
        .settle_agent_task(&room_id, &agent_id, &active_prompt, &run_id, false)
        .unwrap();
    runtime
        .finish_agent_task_settlement(settlement, &active_prompt)
        .await
        .unwrap();

    // Both the one-shot timer AND the repeating cron must remain armed and fire!
    let wakes = runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&room_id), Some(&agent_id))
        .unwrap();
    let oneshot = wakes
        .iter()
        .find(|w| w.kind == "timer" && w.state == "scheduled" && w.label == "survive steer oneshot")
        .expect("one-shot timer must survive unclaimed-steer child restart");
    let due_oneshot = oneshot.next_due_ms.expect("due_oneshot");
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due_oneshot })
        .unwrap();
    let inbox = runtime
        .owned
        .durable_state_store
        .agent_inbox(&room_id, &agent_id, 0)
        .unwrap();
    assert!(
        inbox.iter().any(|e| e.source_id == oneshot.id
            && e.payload["public_answer"]["prompt"] == "survive steer oneshot"),
        "handed-over one-shot timer must fire after unclaimed-steer resume: {inbox:?}"
    );

    let snap = runtime.owned.session_snapshot(&room_id).unwrap();
    assert_eq!(
        snap.agent_triggers().len(),
        1,
        "repeating cron trigger must survive unclaimed-steer child restart"
    );
    let cron_due = snap.agent_triggers()[0].next_run_at_ms();
    runtime.fire_due_agent_triggers(cron_due).await;
    let after_cron = runtime.owned.session_snapshot(&room_id).unwrap();
    let cron_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&after_cron, &agent_id)
        .expect("repeating cron must fire after unclaimed-steer resume");
    assert_eq!(cron_prompt.prompt(), "survive steer cron");
}

/// Review finding 1 (Row 3051): a leased Antigravity run on a worker kernel must NOT settle and
/// drop its native schedule timer, because `settle_agent_task_answered_by` skips leased runs and
/// the worker cannot arm durable wakes on the home kernel.
#[tokio::test]
async fn row3051_review_point1_leased_run_does_not_settle_or_lose_schedule_timer() {
    let worktree = crate::test_support::TestWorktree::new("row3051-review-p1-leased");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
    let run_id = app
        .providers()
        .get_run_for_agent(&room_id, &agent_id)
        .expect("admitted provider run")
        .id()
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Mark the provider run leased through the real worker projection path.
    runtime
        .owned
        .provider_run_projection
        .mark_leased_provider_run(&run_id);

    let mut agy = start_mock_antigravity(
        &run_id,
        &room_id,
        "review-p1-leased",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_leased", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 120, "Prompt": "leased timer must not be lost"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_leased", "status": "completed", "rawOutput": {"taskId": "sched-leased-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LEASED_PARKED"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(&runtime, &room_id, &run_id, &mut agy, "LEASED_PARKED").await;

    // Pause on the worker -> must NOT settle or discard the leased run's native schedule timer.
    std::fs::write(agy.hook_root.join("continuation-paused"), b"1").unwrap();
    let drain =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain leased");
    assert!(
        !drain.prompt_completed,
        "leased Antigravity turn must not settle on a schedule pause when the worker cannot arm home timers"
    );
    assert!(
        chariox_kernel_base::provider::antigravity_runtime::take_handed_over_timers(&run_id)
            .is_empty(),
        "leased run must not park orphaned handed-over timers in worker memory"
    );
}

/// Automated review P2 (Row 3051): when `room_agent_tools = false`, the kernel cannot arm
/// task-backed durable wakes at turn end, so an Antigravity turn paused on native `schedule`
/// must NOT settle and destroy its native schedule timer.
#[tokio::test]
async fn row3051_review_point1b_room_agent_tools_disabled_does_not_settle_or_lose_schedule_timer() {
    let worktree = crate::test_support::TestWorktree::new("row3051-review-p1b-no-tools");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = false;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    crate::test_support::admit_room_test_turn(&mut app, &room_id, &agent_id);
    let run_id = app
        .providers()
        .get_run_for_agent(&room_id, &agent_id)
        .expect("admitted provider run")
        .id()
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime.owned.note_prompt_started(&run_id);

    let mut agy = start_mock_antigravity(
        &run_id,
        &room_id,
        "review-p1b-no-tools",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_notools", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 120, "Prompt": "timer with room_agent_tools disabled"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_notools", "status": "completed", "rawOutput": {"taskId": "sched-notools-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NOTOOLS_PARKED"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(&runtime, &room_id, &run_id, &mut agy, "NOTOOLS_PARKED").await;

    std::fs::write(agy.hook_root.join("continuation-paused"), b"1").unwrap();
    let drain =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain no-tools");
    assert!(
        !drain.prompt_completed,
        "Antigravity turn must not settle and destroy its native schedule when room_agent_tools is disabled"
    );
    assert!(
        chariox_kernel_base::provider::antigravity_runtime::take_handed_over_timers(&run_id)
            .is_empty(),
        "no orphaned handed-over timers when room_agent_tools is disabled"
    );
}

/// Review finding 2 (Row 3051): a workflow step that hands over a native Antigravity schedule
/// timer (either one-shot OR repeating-only cron) must arm its durable wait BEFORE
/// `prepare_follow_up` checks for missing output, so the step enters `Waiting` instead of getting
/// the "Continue the workflow turn." reminder and losing its timer.
#[tokio::test]
async fn row3051_review_point2_workflow_step_arms_timer_before_missing_output_follow_up() {
    for (case_name, schedule_args) in [
        (
            "oneshot",
            r#"{"DurationSeconds": 120, "Prompt": "workflow oneshot wake"}"#,
        ),
        (
            "cron-only",
            r#"{"CronExpression": "*/5 * * * *", "Prompt": "workflow cron wake"}"#,
        ),
        (
            "cron-bounded",
            r#"{"CronExpression": "*/5 * * * *", "MaxIterations": 2, "Prompt": "workflow bounded cron wake"}"#,
        ),
    ] {
        let worktree =
            crate::test_support::TestWorktree::new(&format!("row3051-review-p2-{case_name}"));
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let room_id = session.id().to_string();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&room_id, "dev-stub")
                    .with_alias("wf-p2-agent")
                    .with_model("test-model"),
            )
            .unwrap();
        let agent_id = agent.id().to_string();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    &room_id,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "test-model",
                )
                .with_agent_id(&agent_id),
            )
            .unwrap();
        app.update_provider_run_projection(run);

        let workflow = app
            .sessions_mut()
            .create_workflow(&room_id, Some(format!("wf-p2-{case_name}")))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, workflow.id(), &agent_id)
            .unwrap();
        let _endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, workflow.id(), node.id(), Some("entry".into()))
            .unwrap();
        let (workflow_run, _, _) = app
            .invoke_workflow_endpoint_and_schedule(
                &room_id,
                workflow.id(),
                "entry",
                Some("run workflow step".into()),
            )
            .unwrap();
        let workflow_run_id = workflow_run.id().to_string();
        let active_prompt = app
            .sessions()
            .get_session(&room_id)
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .expect("workflow active prompt")
            .clone();
        assert_eq!(
            active_prompt.workflow_run_id(),
            Some(workflow_run_id.as_str())
        );
        let run_id = app
            .providers()
            .get_run_for_agent(&room_id, &agent_id)
            .expect("workflow active provider run")
            .id()
            .to_string();
        app.mark_active_prompt_delivery(
            &room_id,
            &agent_id,
            active_prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run_id.clone()),
            None,
        )
        .unwrap();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime.owned.note_prompt_started(&run_id);

        let mut agy = start_mock_antigravity(
            &run_id,
            &room_id,
            &format!("review-p2-{case_name}"),
            &format!(
                r#"        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_sched_wf", "name": "schedule", "status": "in_progress", "args": {schedule_args}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_wf", "status": "completed", "rawOutput": {{"taskId": "sched-wf-1"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "WF_PARKED"}}}}}}}})
        time.sleep(30.0)"#
            ),
        );
        drain_until_text(&runtime, &room_id, &run_id, &mut agy, "WF_PARKED").await;

        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let settle_batch =
            drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
        assert!(settle_batch.prompt_completed);
        runtime
            .apply_owned_structured_output_batch(&room_id, &run_id, Vec::new(), settle_batch)
            .await
            .unwrap();
        // Wait for the provider output quiet predicate itself (not a tight fixed sleep) so
        // settle_owned_provider_prompt proceeds through the missing-output follow-up check
        // reliably even under heavy host load.
        let quiet_window = std::time::Duration::from_millis(
            crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 50,
        );
        let quiet_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !runtime
            .owned
            .prompt_output_quiet_after_response(&run_id, quiet_window)
        {
            assert!(
                std::time::Instant::now() < quiet_deadline,
                "case {case_name}: provider output did not reach quiet window before settlement"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }

        // Settle through the REAL `provider_prompt_settlement_runtime.rs` path (which runs
        // `prepare_follow_up` before `settle_agent_task`).
        let _summary = runtime
            .settle_owned_provider_prompt(&room_id, &run_id, true, false, false)
            .await
            .unwrap();

        let snap = runtime.owned.session_snapshot(&room_id).unwrap();
        let remaining_active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snap, &agent_id);
        assert!(
            remaining_active.as_ref().is_none_or(|p| !p
                .id()
                .starts_with(chariox_kernel_base::app::workflow_output_follow_up::FOLLOW_UP_PREFIX)),
            "case {case_name}: workflow step must NOT emit a missing-output follow-up reminder before arming its timer: {remaining_active:?}"
        );
        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&room_id), Some(&agent_id))
            .unwrap();
        assert!(
            tasks
                .iter()
                .any(|t| t.state == ExecutionState::Waiting && t.wait.is_some()),
            "case {case_name}: workflow task must enter Waiting with a durable wait: {tasks:?}"
        );
        let wakes = runtime
            .owned
            .durable_state_store
            .agent_wakes(Some(&room_id), Some(&agent_id))
            .unwrap();
        let timer_wake = wakes
            .iter()
            .find(|w| w.kind == "timer" && w.state == "scheduled")
            .unwrap_or_else(|| {
                panic!("case {case_name}: workflow step must arm a durable timer wake: {wakes:?}")
            })
            .clone();
        assert!(
            snap.agent_triggers().is_empty(),
            "case {case_name}: workflow step must not leak an orphaned standalone AgentTrigger"
        );

        if case_name == "cron-only" {
            assert!(
                timer_wake.detail.get("is_daemon").is_none(),
                "workflow cron wake must not carry unused is_daemon field: {:?}",
                timer_wake.detail
            );
            let due1 = timer_wake
                .next_due_ms
                .expect("workflow cron wake must have first due time");
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::FireWakes { now: due1 })
                .unwrap();
            let wake_after_1 = runtime
                .owned
                .durable_state_store
                .agent_wakes(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|w| w.id == timer_wake.id)
                .unwrap();
            assert_eq!(wake_after_1.state, "scheduled");
            assert_eq!(wake_after_1.fire_count, 1);
            let due2 = wake_after_1
                .next_due_ms
                .expect("workflow cron wake must schedule a second firing");
            assert!(due2 > due1, "second due time must advance past first");
            let events_1: Vec<_> = runtime
                .owned
                .durable_state_store
                .agent_inbox(&room_id, &agent_id, 0)
                .unwrap()
                .into_iter()
                .filter(|e| e.source_id == timer_wake.id)
                .collect();
            assert_eq!(events_1.len(), 1);
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Ack {
                    room: room_id.clone(),
                    agent: agent_id.clone(),
                    sequence: events_1[0].sequence,
                    handled: true,
                    now: due1 + 1_000,
                    reader: None,
                })
                .unwrap();

            // Cold restart between fire #1 and fire #2 must neither lose nor double a firing.
            drop(agy);
            drop(runtime);
            drop(app);
            let restarted_app = crate::test_support::bootstrap_after_test_owner_exit(config).await;
            let restarted = owned_runtime_state(&Arc::new(Mutex::new(restarted_app))).await;
            let reopened = &restarted.owned.durable_state_store;
            reopened
                .agent_lifecycle(Operation::FireWakes { now: due1 + 1_000 })
                .unwrap();
            let after_early: Vec<_> = reopened
                .agent_inbox(&room_id, &agent_id, 0)
                .unwrap()
                .into_iter()
                .filter(|e| e.source_id == timer_wake.id)
                .collect();
            assert_eq!(
                after_early.len(),
                1,
                "restart before due2 must not double fire #1"
            );

            // Fire #2 after restart advances to due3.
            reopened
                .agent_lifecycle(Operation::FireWakes { now: due2 })
                .unwrap();
            let wake_after_2 = reopened
                .agent_wakes(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|w| w.id == timer_wake.id)
                .unwrap();
            assert_eq!(wake_after_2.state, "scheduled");
            assert_eq!(wake_after_2.fire_count, 2);
            let due3 = wake_after_2
                .next_due_ms
                .expect("unbounded workflow cron wake must stay scheduled after fire #2");
            assert!(due3 > due2);
            let events_2: Vec<_> = reopened
                .agent_inbox(&room_id, &agent_id, 0)
                .unwrap()
                .into_iter()
                .filter(|e| e.source_id == timer_wake.id)
                .collect();
            assert_eq!(events_2.len(), 2);

            // Workflow step finishes with its final output -> no third firing occurs.
            let wf_task = reopened
                .agent_tasks(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|t| t.task_id == timer_wake.task_id)
                .unwrap();
            reopened
                .agent_lifecycle(Operation::Attempt {
                    room: room_id.clone(),
                    agent: agent_id.clone(),
                    sequence: events_2[1].sequence,
                    prompt: "wf-step-final-output".into(),
                    target: None,
                    run: Some(run_id.clone()),
                    now: due2 + 1_000,
                    work: None,
                    through: events_2[1].sequence,
                })
                .unwrap();
            reopened
                .agent_lifecycle(Operation::Begin {
                    owner: wf_task.owner_user_id.clone(),
                    room: room_id.clone(),
                    agent: agent_id.clone(),
                    prompt: "wf-step-final-output".into(),
                    run: Some(run_id.clone()),
                    now: due2 + 1_500,
                })
                .unwrap();
            reopened
                .agent_lifecycle(Operation::BindSubmission {
                    room: room_id.clone(),
                    agent: agent_id.clone(),
                    sequence: events_2[1].sequence,
                    prompt: "wf-step-final-output".into(),
                    target: None,
                    run: run_id.clone(),
                    submit_epoch: 1,
                    now: due2 + 1_600,
                    before_send: true,
                })
                .unwrap();
            reopened
                .agent_lifecycle(Operation::Settle {
                    room: room_id.clone(),
                    agent: agent_id.clone(),
                    prompt: "wf-step-final-output".into(),
                    run: run_id.clone(),
                    has_answer: true,
                    cancelled: false,
                    now: due2 + 2_000,
                })
                .unwrap();
            let done_task = reopened
                .agent_tasks(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|t| t.task_id == wf_task.task_id)
                .unwrap();
            assert_eq!(done_task.state, ExecutionState::Done);
            reopened
                .agent_lifecycle(Operation::FireWakes { now: due3 })
                .unwrap();
            let events_3: Vec<_> = reopened
                .agent_inbox(&room_id, &agent_id, 0)
                .unwrap()
                .into_iter()
                .filter(|e| e.source_id == timer_wake.id)
                .collect();
            assert_eq!(
                events_3
                    .iter()
                    .filter(|e| e.kind == "timer_fired")
                    .count(),
                2,
                "after workflow step completes with output, no third firing may happen: {events_3:?}"
            );
            assert!(
                events_3.iter().all(|e| e.state != "pending"),
                "cancelling a finished workflow cron wake must not leave a pending wake event: {events_3:?}"
            );
            let wake_after_done = reopened
                .agent_wakes(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|w| w.id == timer_wake.id)
                .unwrap();
            assert_eq!(wake_after_done.state, "cancelled");
            assert_eq!(wake_after_done.next_due_ms, None);
        } else if case_name == "cron-bounded" {
            let due1 = timer_wake
                .next_due_ms
                .expect("bounded workflow cron must have first due time");
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::FireWakes { now: due1 })
                .unwrap();
            let wake1 = runtime
                .owned
                .durable_state_store
                .agent_wakes(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|w| w.id == timer_wake.id)
                .unwrap();
            assert_eq!(wake1.state, "scheduled");
            assert_eq!(wake1.fire_count, 1);
            let due2 = wake1.next_due_ms.expect("second firing scheduled");
            let ev1 = runtime
                .owned
                .durable_state_store
                .agent_inbox(&room_id, &agent_id, 0)
                .unwrap()
                .into_iter()
                .find(|e| e.source_id == timer_wake.id)
                .unwrap();
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Ack {
                    room: room_id.clone(),
                    agent: agent_id.clone(),
                    sequence: ev1.sequence,
                    handled: true,
                    now: due1 + 1_000,
                    reader: None,
                })
                .unwrap();
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::FireWakes { now: due2 })
                .unwrap();
            let wake2 = runtime
                .owned
                .durable_state_store
                .agent_wakes(Some(&room_id), Some(&agent_id))
                .unwrap()
                .into_iter()
                .find(|w| w.id == timer_wake.id)
                .unwrap();
            assert_eq!(wake2.state, "fired");
            assert_eq!(wake2.fire_count, 2);
            assert_eq!(wake2.next_due_ms, None);
            runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::FireWakes {
                    now: due2 + 600_000,
                })
                .unwrap();
            let total: Vec<_> = runtime
                .owned
                .durable_state_store
                .agent_inbox(&room_id, &agent_id, 0)
                .unwrap()
                .into_iter()
                .filter(|e| e.source_id == timer_wake.id)
                .collect();
            assert_eq!(total.len(), 2, "MaxIterations=2 must stop after 2 firings");
        }
    }
}

/// Review finding 5 (Row 3051): `agent_handed_over_schedule_triggers` must be cleaned up when:
/// (a) the trigger is deleted, (b) the trigger completes (`max_runs` reached),
/// (c) the agent is destroyed, and (d) the Room is deleted/purged.
#[tokio::test]
async fn row3051_review_point5_handed_over_schedule_trigger_table_cleans_up_on_delete_complete_agent_and_room_purge(
) {
    async fn setup_with_handed_over_trigger(
        name: &str,
        max_runs: Option<u64>,
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        chariox_kernel_base::session::AgentTrigger,
    ) {
        let worktree = crate::test_support::TestWorktree::new(name);
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let room_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let owner_user_id = session.owner_user_id().to_string();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    &room_id,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "test-model",
                )
                .with_agent_id(&agent_id),
            )
            .unwrap();
        app.update_provider_run_projection(run);
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (repeat, max_runs) = match max_runs {
            Some(1) => (chariox_kernel_base::session::AgentTriggerRepeat::Once, None),
            other => (
                chariox_kernel_base::session::AgentTriggerRepeat::Every,
                other,
            ),
        };
        let schedule = chariox_kernel_base::session::AgentSchedule {
            trigger: chariox_kernel_base::session::WorkflowScheduleTrigger::cron(
                "0 */5 * * * *",
                "UTC",
            ),
            repeat,
            overlap_policy: chariox_kernel_base::session::WorkflowScheduleOverlapPolicy::Skip,
            max_runs,
        };
        let trigger = runtime
            .owned
            .session_store
            .write()
            .create_agent_schedule_trigger(
                &room_id,
                &agent_id,
                &owner_user_id,
                schedule,
                chariox_kernel_base::session::AgentTriggerBusyPolicy::Queue,
                Some("p5 check".into()),
            )
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .record_handed_over_schedule_trigger(&room_id, &agent_id, trigger.id())
            .unwrap();
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap(),
            vec![trigger.id().to_string()]
        );
        (worktree, runtime, room_id, agent_id, owner_user_id, trigger)
    }

    // (a) Trigger deletion clears the row.
    {
        let (_wt, runtime, room_id, _agent_id, owner_user_id, trigger) =
            setup_with_handed_over_trigger("row3051-p5-del-trig", None).await;
        runtime
            .delete_agent_trigger_by_id(&room_id, trigger.id(), &owner_user_id)
            .unwrap();
        assert!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap()
                .is_empty(),
            "deleting a trigger must remove its row from agent_handed_over_schedule_triggers"
        );
    }

    // (b1) One-shot trigger completion removes the row.
    {
        let (_wt, runtime, room_id, _agent_id, _owner_user_id, trigger) =
            setup_with_handed_over_trigger("row3051-p5-complete-once", Some(1)).await;
        runtime
            .fire_due_agent_triggers(trigger.next_run_at_ms())
            .await;
        assert!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap()
                .is_empty(),
            "a one-shot trigger that finished must be removed from agent_handed_over_schedule_triggers"
        );
    }

    // (b2) Repeating trigger reaching max_runs (`done() == true`) removes the row.
    {
        let (_wt, runtime, room_id, agent_id, _owner_user_id, trigger) =
            setup_with_handed_over_trigger("row3051-p5-complete-maxruns", Some(2)).await;
        runtime
            .fire_due_agent_triggers(trigger.next_run_at_ms())
            .await;
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap(),
            vec![trigger.id().to_string()],
            "repeating trigger with 1 of 2 runs left must stay tracked"
        );
        let snap = runtime.owned.session_snapshot(&room_id).unwrap();
        let after_first = snap
            .agent_triggers()
            .iter()
            .find(|t| t.id() == trigger.id())
            .expect("trigger still present after run 1 of 2");
        assert_eq!(after_first.fired(), 1, "run 1 of 2 must have fired");
        let next_due = after_first.next_run_at_ms();
        let _ = runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&snap, &agent_id);
        runtime.fire_due_agent_triggers(next_due).await;
        let snap_after_second = runtime.owned.session_snapshot(&room_id).unwrap();
        let after_second = snap_after_second
            .agent_triggers()
            .iter()
            .find(|t| t.id() == trigger.id())
            .expect("repeating trigger remains present in done state");
        assert_eq!(after_second.fired(), 2, "run 2 of 2 must have fired");
        assert!(
            after_second.done(),
            "trigger must be marked done at max_runs"
        );
        assert!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap()
                .is_empty(),
            "a repeating trigger that reached max_runs must be removed from agent_handed_over_schedule_triggers"
        );
    }

    // (c) Destroying the agent clears its rows.
    {
        let (_wt, runtime, room_id, agent_id, owner_user_id, _trigger) =
            setup_with_handed_over_trigger("row3051-p5-del-agent", None).await;
        runtime
            .owned
            .destroy_agent(&agent_id, &owner_user_id)
            .unwrap();
        assert!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap()
                .is_empty(),
            "destroying an agent must remove its rows from agent_handed_over_schedule_triggers"
        );
    }

    // (d) Purging a deleted Room clears its rows.
    {
        let (_wt, runtime, room_id, agent_id, owner_user_id, _trigger) =
            setup_with_handed_over_trigger("row3051-p5-purge-room", None).await;
        runtime
            .owned
            .durable_state_store
            .purge_deleted_session_rows(&owner_user_id, &room_id, &[agent_id])
            .unwrap();
        assert!(
            runtime
                .owned
                .durable_state_store
                .handed_over_schedule_triggers_for_room(&room_id)
                .unwrap()
                .is_empty(),
            "purging a deleted Room must remove its rows from agent_handed_over_schedule_triggers"
        );
    }
}

/// Review finding (round 3, Row 3051): a workflow step with a handed-over repeating cron timer
/// must finish cleanly (node Completed, task Done, cron wake cancelled, no further firing) when
/// its turn after a firing delivers real final workflow output through `settle_owned_provider_prompt`.
#[tokio::test]
async fn row3051_review_r3_workflow_repeating_cron_finishes_when_output_delivered_after_firing() {
    let worktree = crate::test_support::TestWorktree::new("row3051-review-r3-wf-after-fire");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&room_id, "dev-stub")
                .with_alias("wf-r3-after-fire")
                .with_model("test-model"),
        )
        .unwrap();
    let agent_id = agent.id().to_string();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &room_id,
                "dev-stub",
                "dev-stub",
                "default",
                "test-model",
            )
            .with_agent_id(&agent_id),
        )
        .unwrap();
    app.update_provider_run_projection(run);

    let workflow = app
        .sessions_mut()
        .create_workflow(&room_id, Some("wf-r3-after-fire".into()))
        .unwrap();
    let node = app
        .sessions_mut()
        .add_workflow_node(&room_id, workflow.id(), &agent_id)
        .unwrap();
    let _endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(&room_id, workflow.id(), node.id(), Some("entry".into()))
        .unwrap();
    let (workflow_run, _, _) = app
        .invoke_workflow_endpoint_and_schedule(
            &room_id,
            workflow.id(),
            "entry",
            Some("run workflow step".into()),
        )
        .unwrap();
    let workflow_run_id = workflow_run.id().to_string();
    let active_prompt = app
        .sessions()
        .get_session(&room_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .expect("workflow active prompt")
        .clone();
    let workflow_node_run_id = active_prompt
        .workflow_node_run_id()
        .expect("workflow node run id")
        .to_string();
    let run_id = app
        .providers()
        .get_run_for_agent(&room_id, &agent_id)
        .expect("workflow active provider run")
        .id()
        .to_string();
    app.mark_active_prompt_delivery(
        &room_id,
        &agent_id,
        active_prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run_id.clone()),
        None,
    )
    .unwrap();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime.owned.note_prompt_started(&run_id);

    // Turn 1: schedule a repeating cron and pause without workflow output.
    let mut agy = start_mock_antigravity(
        &run_id,
        &room_id,
        "review-r3-after-fire",
        r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_r3", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "*/5 * * * *", "Prompt": "check workflow build"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_r3", "status": "completed", "rawOutput": {"taskId": "sched-r3-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "WF_R3_PARKED"}}}})
        time.sleep(30.0)"#,
    );
    drain_until_text(&runtime, &room_id, &run_id, &mut agy, "WF_R3_PARKED").await;
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
    let settle_batch =
        drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
    assert!(settle_batch.prompt_completed);
    runtime
        .apply_owned_structured_output_batch(&room_id, &run_id, Vec::new(), settle_batch)
        .await
        .unwrap();
    let quiet_window = std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 50,
    );
    let quiet_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !runtime
        .owned
        .prompt_output_quiet_after_response(&run_id, quiet_window)
    {
        assert!(std::time::Instant::now() < quiet_deadline);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    runtime
        .settle_owned_provider_prompt(&room_id, &run_id, true, false, false)
        .await
        .unwrap();
    drop(agy);

    let timer_wake = runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&room_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|w| w.kind == "timer" && w.state == "scheduled")
        .expect("turn 1 must arm recurring workflow cron wake");
    let due1 = timer_wake.next_due_ms.expect("due1");

    // Fire #1 wakes the workflow step while keeping the cron scheduled for due2.
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due1 })
        .unwrap();
    let wake_after_1 = runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&room_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|w| w.id == timer_wake.id)
        .unwrap();
    assert_eq!(wake_after_1.state, "scheduled");
    let due2 = wake_after_1.next_due_ms.expect("due2");
    let fire1_event = runtime
        .owned
        .durable_state_store
        .agent_inbox(&room_id, &agent_id, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == timer_wake.id && e.kind == "timer_fired")
        .expect("fire #1 event");

    // Turn 2: wake turn delivers real final workflow output and settles via settle_owned_provider_prompt.
    let turn2_prompt_id = "wf-r3-turn2-output".to_string();
    let wf_task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&room_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == timer_wake.task_id)
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Attempt {
            room: room_id.clone(),
            agent: agent_id.clone(),
            sequence: fire1_event.sequence,
            prompt: turn2_prompt_id.clone(),
            target: None,
            run: Some(run_id.clone()),
            now: due1 + 1_000,
            work: None,
            through: fire1_event.sequence,
        })
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: wf_task.owner_user_id.clone(),
            room: room_id.clone(),
            agent: agent_id.clone(),
            prompt: turn2_prompt_id.clone(),
            run: Some(run_id.clone()),
            now: due1 + 1_500,
        })
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::BindSubmission {
            room: room_id.clone(),
            agent: agent_id.clone(),
            sequence: fire1_event.sequence,
            prompt: turn2_prompt_id.clone(),
            target: None,
            run: run_id.clone(),
            submit_epoch: 1,
            now: due1 + 1_600,
            before_send: true,
        })
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Receipt {
            room: room_id.clone(),
            agent: agent_id.clone(),
            sequence: fire1_event.sequence,
            state: "accepted".into(),
            now: due1 + 1_650,
        })
        .unwrap();
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Ack {
            room: room_id.clone(),
            agent: agent_id.clone(),
            sequence: fire1_event.sequence,
            handled: true,
            now: due1 + 1_700,
            reader: None,
        })
        .unwrap();

    let turn2_prompt = crate::session::PromptQueueItem::new(
        turn2_prompt_id.clone(),
        active_prompt.source_attachment_id(),
        &agent_id,
        "timer wake turn delivering final workflow output",
        crate::session::PromptStatus::Running,
    )
    .with_workflow_context(&workflow_run_id, &workflow_node_run_id);
    {
        let mut locked = app.lock().await;
        let _ = locked
            .prompt_owner_submit_prepared_prompt(&room_id, turn2_prompt.clone(), false)
            .unwrap();
        locked
            .mark_active_prompt_delivery(
                &room_id,
                &agent_id,
                &turn2_prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run_id.clone()),
                None,
            )
            .unwrap();
    }
    runtime
        .owned
        .record_started_user_prompt(&room_id, turn2_prompt.source_attachment_id(), &turn2_prompt)
        .unwrap();
    runtime.owned.note_prompt_started(&run_id);
    runtime
        .apply_owned_structured_output_batch(
            &room_id,
            &run_id,
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("wf-r3-final-output".to_string()),
                    bytes: b"```json\n{\"summary\":\"done\",\"output\":{\"message\":\"final result\"}}\n```"
                        .to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "wf-r3-final-output".to_string(),
                    completed_at_ms: unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .unwrap();
    let quiet_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !runtime
        .owned
        .prompt_output_quiet_after_response(&run_id, quiet_window)
    {
        assert!(std::time::Instant::now() < quiet_deadline);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    runtime
        .settle_owned_provider_prompt(&room_id, &run_id, true, false, false)
        .await
        .unwrap();

    let final_task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&room_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == wf_task.task_id)
        .unwrap();
    assert_eq!(
        final_task.state,
        ExecutionState::Done,
        "workflow task must reach Done (not Waiting) after delivering final output: {final_task:?}"
    );
    let final_snap = runtime.owned.session_snapshot(&room_id).unwrap();
    let final_wf = final_snap
        .workflow_run(&workflow_run_id)
        .cloned()
        .or_else(|| {
            runtime
                .owned
                .durable_state_store
                .resolve_workflow_run(final_snap.host_daemon_id(), &room_id, &workflow_run_id)
                .unwrap()
        })
        .expect("workflow run");
    assert_eq!(
        final_wf.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Completed,
        "workflow node must reach Completed after final output: {:?}",
        final_wf.node_runs()[0]
    );
    assert_eq!(
        final_wf.status(),
        crate::session::WorkflowRunStatus::Completed,
        "workflow run must reach Completed after final output"
    );
    let wake_after_output = runtime
        .owned
        .durable_state_store
        .agent_wakes(Some(&room_id), Some(&agent_id))
        .unwrap()
        .into_iter()
        .find(|w| w.id == timer_wake.id)
        .unwrap();
    assert_eq!(
        wake_after_output.state, "cancelled",
        "repeating workflow cron wake must be cancelled once final output is delivered"
    );
    assert_eq!(wake_after_output.next_due_ms, None);

    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::FireWakes { now: due2 })
        .unwrap();
    let all_wake_events: Vec<_> = runtime
        .owned
        .durable_state_store
        .agent_inbox(&room_id, &agent_id, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == timer_wake.id)
        .collect();
    assert_eq!(
        all_wake_events
            .iter()
            .filter(|e| e.kind == "timer_fired")
            .count(),
        1,
        "no second firing may occur after the step delivered its final output: {all_wake_events:?}"
    );
    assert!(
        all_wake_events.iter().all(|e| e.state != "pending"),
        "cancelling the workflow cron wake on final output must not leave a pending wake: {all_wake_events:?}"
    );
}

/// Review finding (round 3, Row 3051): when a single workflow turn both creates a native schedule
/// (cron or one-shot) and delivers its real final workflow output, `settle_owned_provider_prompt`
/// must complete the node and task without arming or yielding on any timer.
#[tokio::test]
async fn row3051_review_r3_workflow_schedule_and_output_in_same_turn_completes_cleanly() {
    for (case_name, schedule_args) in [
        (
            "cron",
            r#"{"CronExpression": "*/5 * * * *", "Prompt": "same-turn cron"}"#,
        ),
        (
            "oneshot",
            r#"{"DurationSeconds": 120, "Prompt": "same-turn oneshot"}"#,
        ),
    ] {
        let worktree =
            crate::test_support::TestWorktree::new(&format!("row3051-review-r3-same-{case_name}"));
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let room_id = session.id().to_string();
        let agent = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&room_id, "dev-stub")
                    .with_alias("wf-r3-same-turn")
                    .with_model("test-model"),
            )
            .unwrap();
        let agent_id = agent.id().to_string();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    &room_id,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "test-model",
                )
                .with_agent_id(&agent_id),
            )
            .unwrap();
        app.update_provider_run_projection(run);

        let workflow = app
            .sessions_mut()
            .create_workflow(&room_id, Some(format!("wf-r3-same-{case_name}")))
            .unwrap();
        let node = app
            .sessions_mut()
            .add_workflow_node(&room_id, workflow.id(), &agent_id)
            .unwrap();
        let _endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(&room_id, workflow.id(), node.id(), Some("entry".into()))
            .unwrap();
        let (workflow_run, _, _) = app
            .invoke_workflow_endpoint_and_schedule(
                &room_id,
                workflow.id(),
                "entry",
                Some("run workflow step".into()),
            )
            .unwrap();
        let workflow_run_id = workflow_run.id().to_string();
        let active_prompt = app
            .sessions()
            .get_session(&room_id)
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .expect("workflow active prompt")
            .clone();
        let run_id = app
            .providers()
            .get_run_for_agent(&room_id, &agent_id)
            .expect("workflow active provider run")
            .id()
            .to_string();
        app.mark_active_prompt_delivery(
            &room_id,
            &agent_id,
            active_prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run_id.clone()),
            None,
        )
        .unwrap();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime.owned.note_prompt_started(&run_id);

        let mut agy = start_mock_antigravity(
            &run_id,
            &room_id,
            &format!("review-r3-same-{case_name}"),
            &format!(
                r#"        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_sched_same", "name": "schedule", "status": "in_progress", "args": {schedule_args}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_same", "status": "completed", "rawOutput": {{"taskId": "sched-same-1"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "```json\n{{\"summary\":\"done\",\"output\":{{\"message\":\"same-turn output\"}}}}\n```"}}}}}}}})
        time.sleep(30.0)"#
            ),
        );
        drain_until_text(&runtime, &room_id, &run_id, &mut agy, "same-turn output").await;
        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let _ = run_steer_hook(&agy.hook_root, non_final_stop_payload());
        let settle_batch =
            drain_antigravity_events(&agy.run, &mut agy.binding.state, None).expect("drain settle");
        assert!(settle_batch.prompt_completed);
        runtime
            .apply_owned_structured_output_batch(&room_id, &run_id, Vec::new(), settle_batch)
            .await
            .unwrap();
        let quiet_window = std::time::Duration::from_millis(
            crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 50,
        );
        let quiet_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !runtime
            .owned
            .prompt_output_quiet_after_response(&run_id, quiet_window)
        {
            assert!(std::time::Instant::now() < quiet_deadline);
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        runtime
            .settle_owned_provider_prompt(&room_id, &run_id, true, false, false)
            .await
            .unwrap();

        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&room_id), Some(&agent_id))
            .unwrap();
        assert!(
            tasks.iter().all(|t| t.state == ExecutionState::Done),
            "case {case_name}: task must reach Done (not Waiting) when schedule and final output occur in the same turn: {tasks:?}"
        );
        let snap = runtime.owned.session_snapshot(&room_id).unwrap();
        let wf = snap
            .workflow_run(&workflow_run_id)
            .cloned()
            .or_else(|| {
                runtime
                    .owned
                    .durable_state_store
                    .resolve_workflow_run(snap.host_daemon_id(), &room_id, &workflow_run_id)
                    .unwrap()
            })
            .expect("workflow run");
        assert_eq!(
            wf.node_runs()[0].status(),
            crate::session::WorkflowNodeRunStatus::Completed,
            "case {case_name}: workflow node must reach Completed: {:?}",
            wf.node_runs()[0]
        );
        assert_eq!(
            wf.status(),
            crate::session::WorkflowRunStatus::Completed,
            "case {case_name}: workflow run must reach Completed"
        );
        let live_wakes = runtime
            .owned
            .durable_state_store
            .agent_wakes(Some(&room_id), Some(&agent_id))
            .unwrap();
        assert!(
            live_wakes.iter().all(|w| w.state != "scheduled"),
            "case {case_name}: no scheduled timer wake may remain when final output is already delivered: {live_wakes:?}"
        );
        assert!(
            snap.agent_triggers().is_empty(),
            "case {case_name}: no standalone AgentTrigger may be created"
        );
    }
}
