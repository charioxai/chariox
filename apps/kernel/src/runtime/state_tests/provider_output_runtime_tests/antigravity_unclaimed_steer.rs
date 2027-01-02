//! Row 3324 (charioxai/tracker#2271): an urgent message steered into Antigravity counts as
//! delivered only when Antigravity really takes it (claimed by a steer hook or sent over ACP via
//! `session/prompt`). Any unclaimed steer dropped by Stop, next turn / turn end, provider restart,
//! or a schedule-paused turn returns to `pending` in `agent_inbox` and arrives with the next turn,
//! once and not twice.

use super::*;
use crate::app::DaemonAppUpperExt as _;
use crate::durable_state::agent_lifecycle::Operation;
use crate::provider::antigravity_runtime::{
    attach_antigravity_steer_hooks, initialize_antigravity_runtime,
};
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderRuntimeBinding,
    RuntimeProviderRun,
};
use crate::session::unix_epoch_ms;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct MockAntigravityFixture {
    _worktree: crate::test_support::TestWorktree,
    _script_dir: crate::test_temp_dir::TestTempDir,
    app: Arc<Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    room_id: String,
    agent_id: String,
    sender_id: String,
    account_profile: String,
    run_id: String,
    active_prompt: crate::session::PromptQueueItem,
    hook_root: PathBuf,
    prompts_log: PathBuf,
}

fn run_steer_hook(hook_root: &Path, input: serde_json::Value) -> serde_json::Value {
    let mut child = std::process::Command::new("node")
        .arg("./chariox-steer-hook.mjs")
        .current_dir(hook_root.join(".agents"))
        .env("CHARIOX_ANTIGRAVITY_STEER_HOOK_DIR", hook_root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn steer hook");
    {
        use std::io::Write as _;
        child
            .stdin
            .take()
            .expect("hook stdin")
            .write_all(input.to_string().as_bytes())
            .expect("write hook stdin");
    }
    let output = child.wait_with_output().expect("wait hook");
    assert!(
        output.status.success(),
        "steer hook failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).expect("parse hook output")
}

fn build_mock_antigravity_run(
    run_id: &str,
    room_id: &str,
    agent_id: &str,
    account_profile: &str,
    script_path: &Path,
    working_dir: &Path,
) -> (RuntimeProviderRun, PathBuf) {
    let request = LaunchProviderRequest::new(
        room_id,
        "antigravity",
        "antigravity",
        account_profile,
        "gemini-test",
    )
    .with_agent_id(agent_id)
    .with_working_directory(working_dir.to_path_buf())
    .with_execution_mode(crate::provider::AgentExecutionMode::Build)
    .with_permission_level(crate::provider::AgentPermissionLevel::Yolo);
    let mut launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "antigravity:acp".to_string(),
        pty_target: None,
        pty_program: Some(script_path.display().to_string()),
        pty_args: Vec::new(),
        pty_env: BTreeMap::new(),
        pty_env_remove: Vec::new(),
        working_directory: Some(working_dir.to_path_buf()),
        structured_endpoint: Some("stdio://antigravity".to_string()),
    };
    let mut hook_guard = attach_antigravity_steer_hooks(&mut launch)
        .expect("attach steer hooks")
        .expect("hook root");
    let hook_root = hook_guard.path().to_path_buf();
    hook_guard.persist_for_launch();
    let mut run = RuntimeProviderRun::new(run_id, &request, launch);
    run.mark_running();
    (run, hook_root)
}

fn write_mock_acp_script(
    dir: &Path,
    name: &str,
    prompts_log: &Path,
    fail_resume_once_flag: Option<&Path>,
    prompt_handler: &str,
) -> PathBuf {
    let script_path = dir.join(format!("mock-acp-{name}.py"));
    let resume_handler = match fail_resume_once_flag {
        Some(flag) => format!(
            r#"    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "model", "currentValue": "gemini-test"}}, {{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/resume":
        if os.path.exists({flag:?}):
            os.remove({flag:?})
            send({{"jsonrpc": "2.0", "id": req_id, "error": {{"code": -32000, "message": "resume failed once"}}}})
        else:
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "model", "currentValue": "gemini-test"}}, {{"id": "mode", "currentValue": "default"}}]}}}})
"#
        ),
        None => r#"    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "model", "currentValue": "gemini-test"}, {"id": "mode", "currentValue": "default"}]}})
"#
        .to_string(),
    };
    let body = format!(
        r#"#!/usr/bin/env python3
import json, os, sys, time

PROMPTS_LOG = {prompts_log:?}
session_id = "ag-r3324-{name}"
turn_index = 0

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def log_prompt(params):
    with open(PROMPTS_LOG, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(params.get("prompt") or []) + "\n")
        fh.flush()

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
{resume_handler}    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": "model", "currentValue": "gemini-test"}}, {{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/cancel":
        if req_id is not None:
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
    elif method == "session/prompt":
        turn_index += 1
        log_prompt(params)
{prompt_handler}
"#
    );
    std::fs::write(&script_path, body).expect("write mock acp script");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod mock acp script");
    script_path
}

async fn setup_active_antigravity_turn(
    label: &str,
    fail_resume_once_flag: Option<&Path>,
    prompt_handler: &str,
    ready_marker: &str,
) -> MockAntigravityFixture {
    let worktree = crate::test_support::TestWorktree::new(label);
    let script_dir = crate::test_temp_dir::TestTempDir::new(label);
    let prompts_log = script_dir.path().join("prompts.jsonl");
    let script_path = write_mock_acp_script(
        script_dir.path(),
        label,
        &prompts_log,
        fail_resume_once_flag,
        prompt_handler,
    );

    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let sender_id = sender.id().to_string();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&room_id, "antigravity")
                .with_alias("r3324-target")
                .with_model("gemini-test"),
        )
        .unwrap();
    let agent_id = agent.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            &room_id,
            "owner-cli",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();

    let profile = crate::test_support::authenticate_provider_account(
        &app.provider_account_profile_registry(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        "antigravity",
        "default",
    )
    .unwrap();
    let account_profile = profile.profile_id.clone();

    let run_id = format!("run-{label}-1");
    let (run, hook_root) = build_mock_antigravity_run(
        &run_id,
        &room_id,
        &agent_id,
        &account_profile,
        &script_path,
        worktree.path(),
    );
    let binding = initialize_antigravity_runtime(&run).expect("init mock antigravity");
    app.providers_mut().insert_run_for_test(run.clone());
    app.providers_mut()
        .apply_runtime_binding(&run_id, ProviderRuntimeBinding::Antigravity(binding))
        .expect("apply runtime binding");
    app.update_provider_run_projection(run.clone());

    let turn1_prompt = crate::session::PromptQueueItem::new(
        format!("turn1-{label}"),
        attachment.id(),
        &agent_id,
        "initial work turn",
        crate::session::PromptStatus::Running,
    );
    let active_prompt = match app
        .prompt_owner_submit_prepared_prompt(&room_id, turn1_prompt, false)
        .unwrap()
    {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        other => panic!("expected Started for turn 1, got {other:?}"),
    };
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
    let catalog_request = crate::local::GetProviderCatalogRequest {
        provider: Some("antigravity".to_string()),
        account_profiles: BTreeMap::from([("antigravity".to_string(), account_profile.clone())]),
        ..Default::default()
    };
    let catalog_key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(
        crate::session::DEFAULT_LOCAL_USER_ID,
        &catalog_request,
    );
    let catalog = crate::provider::OpenCodeProviderCatalog {
        all: vec![crate::provider::OpenCodeProviderInfo {
            id: "antigravity".to_string(),
            name: "antigravity".to_string(),
            remote_machine_aliases: Vec::new(),
            models: BTreeMap::from([(
                "gemini-test".to_string(),
                crate::provider::OpenCodeProviderModel {
                    id: "gemini-test".to_string(),
                    name: "gemini-test".to_string(),
                    status: "active".to_string(),
                    aliases: Vec::new(),
                    limit: None,
                    variants: BTreeMap::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        }],
        default: BTreeMap::from([("antigravity".to_string(), "gemini-test".to_string())]),
        connected: vec!["antigravity".to_string()],
    };
    runtime
        .owned
        .provider_catalog_projection
        .update_scoped(&catalog_key, catalog);
    runtime
        .owned
        .record_started_user_prompt(
            &room_id,
            active_prompt.source_attachment_id(),
            &active_prompt,
        )
        .unwrap();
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

    let mut receipt = runtime
        .owned
        .provider_store
        .enqueue_structured_prompt_submit(
            room_id.clone(),
            run_id.clone(),
            agent_id.clone(),
            active_prompt.id().to_string(),
            active_prompt.id(),
            &run,
            "START_TURN_1",
            "",
            &[],
            crate::prompt_assembly::PromptAssemblyMode::NormalProviderTurn,
            None,
            false,
            None,
        )
        .expect("enqueue turn 1");
    let submit_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(ack) = receipt.try_recv() {
            assert_eq!(ack, crate::provider::ProviderPromptSubmitReceipt::Accepted);
            break;
        }
        assert!(Instant::now() < submit_deadline, "turn 1 submit timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = runtime.owned.reap_structured_prompt_jobs();

    let fx = MockAntigravityFixture {
        _worktree: worktree,
        _script_dir: script_dir,
        app,
        runtime,
        room_id,
        agent_id,
        sender_id,
        account_profile,
        run_id,
        active_prompt,
        hook_root,
        prompts_log,
    };
    poll_until(&fx, Duration::from_secs(8), |batch| {
        batch.chunks.iter().any(|c| {
            c.kind == crate::terminal::TerminalOutputKind::ProviderOutput
                && String::from_utf8_lossy(&c.bytes).contains(ready_marker)
        })
    })
    .await;
    fx
}

async fn poll_until(
    fx: &MockAntigravityFixture,
    timeout: Duration,
    mut predicate: impl FnMut(&crate::provider::ProviderPromptSignalBatch) -> bool,
) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let _ = fx
            .runtime
            .owned
            .provider_store
            .enqueue_structured_output_poll(&fx.run_id);
        tokio::time::sleep(Duration::from_millis(25)).await;
        for job in fx
            .runtime
            .owned
            .provider_store
            .drain_finished_structured_output_poll_jobs_for_run(&fx.run_id)
        {
            if let Ok(Some(batch)) = job.result {
                let matched = predicate(&batch);
                let _ = fx
                    .runtime
                    .apply_owned_structured_output_batch(&fx.room_id, &fx.run_id, Vec::new(), batch)
                    .await;
                if matched {
                    return;
                }
            }
        }
    }
    panic!("timed out waiting for structured output condition");
}

fn enqueue_urgent_peer_message(
    fx: &MockAntigravityFixture,
    occurrence_id: &str,
    text: &str,
) -> u64 {
    let mut event = crate::durable_state::agent_lifecycle::InboxEvent {
        sequence: 0,
        room_id: fx.room_id.clone(),
        agent_id: fx.agent_id.clone(),
        source_id: fx.sender_id.clone(),
        occurrence_id: occurrence_id.to_string(),
        kind: "message".to_string(),
        payload: serde_json::json!({
            "message": text,
            "sender_room_id": fx.room_id,
        }),
        urgent: true,
        reply_requested: false,
        state: "pending".to_string(),
        prompt_id: None,
        target_prompt_id: None,
        provider_run_id: None,
        arrived_at_ms: Some(unix_epoch_ms()),
        attempted_at_ms: None,
        submit_epoch: None,
        resumed_at_ms: None,
    };
    event.urgent = true;
    match fx
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(event))
        .unwrap()
    {
        crate::durable_state::agent_lifecycle::Outcome::Event(ev) => ev.sequence,
        other => panic!("expected Event outcome, got {other:?}"),
    }
}

fn inbox_row(
    fx: &MockAntigravityFixture,
    sequence: u64,
) -> crate::durable_state::agent_lifecycle::InboxEvent {
    fx.runtime
        .owned
        .durable_state_store
        .agent_inbox(&fx.room_id, &fx.agent_id, sequence - 1)
        .unwrap()
        .into_iter()
        .find(|row| row.sequence == sequence)
        .expect("inbox row")
}

async fn deliver_and_reap(fx: &MockAntigravityFixture) {
    fx.runtime
        .deliver_agent_inbox(&fx.room_id, &fx.agent_id)
        .await
        .unwrap();
    let _ = fx.runtime.owned.reap_structured_prompt_jobs();
}

async fn stop_active_turn(fx: &MockAntigravityFixture) {
    fx.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::NoteTurnCancel {
            task: fx.active_prompt.id().to_string(),
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Agent,
        })
        .unwrap();
    fx.runtime
        .owned
        .cancel_active_prompt_only(&fx.room_id, &fx.agent_id)
        .unwrap();
    fx.runtime
        .owned
        .provider_store
        .enqueue_structured_prompt_abort(
            fx.room_id.clone(),
            fx.run_id.clone(),
            fx.active_prompt.id().to_string(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while fx
        .runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_abort_jobs()
        .is_empty()
    {
        assert!(Instant::now() < deadline, "abort timed out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = fx.runtime.owned.settle_stopped_agent_task(
        &fx.room_id,
        &fx.agent_id,
        &fx.active_prompt,
        &fx.run_id,
    );
}

async fn attach_fresh_mock_run(
    fx: &MockAntigravityFixture,
    run_id: &str,
    script_label: &str,
    prompts_log: &Path,
) {
    let handler = r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NEXT_RUN_OK"}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;
    let script = write_mock_acp_script(
        fx._script_dir.path(),
        script_label,
        prompts_log,
        None,
        handler,
    );
    let (run, _hook) = build_mock_antigravity_run(
        run_id,
        &fx.room_id,
        &fx.agent_id,
        &fx.account_profile,
        &script,
        fx._worktree.path(),
    );
    let binding = initialize_antigravity_runtime(&run).expect("init replacement run");
    let locked = fx.app.lock().await;
    locked.providers_mut().insert_run_for_test(run.clone());
    locked
        .providers_mut()
        .apply_runtime_binding(run_id, ProviderRuntimeBinding::Antigravity(binding))
        .unwrap();
    locked.update_provider_run_projection(run);
}

fn count_prompt_deliveries(prompts_log: &Path, needle: &str) -> usize {
    let raw = std::fs::read_to_string(prompts_log).unwrap_or_default();
    raw.lines().filter(|line| line.contains(needle)).count()
}

async fn wait_for_prompt_delivery_count(prompts_log: &Path, needle: &str, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if count_prompt_deliveries(prompts_log, needle) >= expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        count_prompt_deliveries(prompts_log, needle),
        expected,
        "timed out waiting for {expected} delivery(ies) of {needle:?} in {:?}",
        std::fs::read_to_string(prompts_log).unwrap_or_default()
    );
}

/// Row 3324 Scenario 1 (Stop): an unclaimed steer dropped by Stop returns to `pending` and
/// arrives once on the next turn; if a hook already claimed it before Stop, it is never sent again.
#[tokio::test]
async fn row3324_stop_requeues_unclaimed_antigravity_steer_once_and_not_when_hook_claimed() {
    let handler = r#"        if turn_index == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "STOP_READY"}}}})
            for cancel_line in sys.stdin:
                cancel_msg = json.loads(cancel_line.strip())
                if cancel_msg.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    break
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NEXT_TURN_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;

    // (A) Unclaimed steer dropped on Stop -> returns to pending -> delivered once on next turn.
    {
        let fx = setup_active_antigravity_turn("r3324-stop-unclaimed", None, handler, "STOP_READY")
            .await;
        let payload = "ROW3324_STOP_UNCLAIMED_MSG";
        let seq = enqueue_urgent_peer_message(&fx, "occ-stop-unclaimed", payload);

        deliver_and_reap(&fx).await;
        assert_eq!(inbox_row(&fx, seq).state, "accepted");
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 0);

        stop_active_turn(&fx).await;
        assert_eq!(
            inbox_row(&fx, seq).state,
            "pending",
            "unclaimed steer dropped by Stop must return to pending in agent_inbox"
        );

        deliver_and_reap(&fx).await;
        wait_for_prompt_delivery_count(&fx.prompts_log, payload, 1).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);

        deliver_and_reap(&fx).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
    }

    // (B) Control: hook DID claim pending/ before Stop -> stays acknowledged, never redelivered.
    {
        let fx =
            setup_active_antigravity_turn("r3324-stop-claimed", None, handler, "STOP_READY").await;
        let payload = "ROW3324_STOP_CLAIMED_MSG";
        let seq = enqueue_urgent_peer_message(&fx, "occ-stop-claimed", payload);

        deliver_and_reap(&fx).await;
        let hook_out = run_steer_hook(
            &fx.hook_root,
            serde_json::json!({ "hookEventName": "PreInvocation" }),
        );
        assert!(hook_out.to_string().contains(payload));

        stop_active_turn(&fx).await;
        assert_eq!(
            inbox_row(&fx, seq).state,
            "acknowledged",
            "steer already claimed by hook must remain acknowledged after Stop"
        );
        deliver_and_reap(&fx).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 0);
    }
}

/// Row 3324 Scenario 2 (next turn): an unclaimed steer dropped when a turn ends with error
/// returns to `pending` and arrives once on the next turn; when `apply_prompt_response` delivers
/// it via `session/prompt`, it arrives once and not twice.
#[tokio::test]
async fn row3324_next_turn_requeues_unclaimed_steer_on_error_and_not_when_continued() {
    // (A) Turn 1 ends with a provider error while steer sits unclaimed in pending/.
    {
        let gate_dir = crate::test_temp_dir::TestTempDir::new("r3324-next-err-gate");
        let gate = gate_dir.path().join("release-error");
        let handler = format!(
            r#"        if turn_index == 1:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "ERR_TURN_READY"}}}}}}}})
            while not os.path.exists({gate:?}):
                time.sleep(0.02)
            send({{"jsonrpc": "2.0", "id": req_id, "error": {{"code": -32000, "message": "transient turn failure"}}}})
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "RECOVERED_NEXT_TURN"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})"#
        );
        let fx =
            setup_active_antigravity_turn("r3324-next-err", None, &handler, "ERR_TURN_READY").await;
        let payload = "ROW3324_NEXT_TURN_ERR_MSG";
        let seq = enqueue_urgent_peer_message(&fx, "occ-next-err", payload);

        deliver_and_reap(&fx).await;
        assert_eq!(inbox_row(&fx, seq).state, "accepted");

        std::fs::write(&gate, b"1").unwrap();
        poll_until(&fx, Duration::from_secs(5), |batch| batch.prompt_completed).await;
        fx.runtime
            .fail_owned_provider_prompt_with_termination_if_matches(
                &fx.room_id,
                &fx.run_id,
                "transient turn failure",
                false,
                Some(fx.active_prompt.id()),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            inbox_row(&fx, seq).state,
            "pending",
            "unclaimed steer dropped on errored turn must return to pending"
        );
        let _ = fx
            .runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&fx.room_id, &fx.run_id);
        attach_fresh_mock_run(
            &fx,
            "run-r3324-next-err-2",
            "r3324-next-err-2",
            &fx.prompts_log,
        )
        .await;

        deliver_and_reap(&fx).await;
        wait_for_prompt_delivery_count(&fx.prompts_log, payload, 1).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
    }

    // (B) Control: clean turn end sends unclaimed via `session/prompt` once and not twice.
    {
        let gate_dir = crate::test_temp_dir::TestTempDir::new("r3324-next-cont-gate");
        let gate = gate_dir.path().join("release-end");
        let handler = format!(
            r#"        if turn_index == 1:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "CONT_TURN_READY"}}}}}}}})
            while not os.path.exists({gate:?}):
                time.sleep(0.02)
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "CONT_DONE"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})"#
        );
        let fx =
            setup_active_antigravity_turn("r3324-next-cont", None, &handler, "CONT_TURN_READY")
                .await;
        let payload = "ROW3324_CONTINUED_ONCE_MSG";
        let seq = enqueue_urgent_peer_message(&fx, "occ-next-cont", payload);

        deliver_and_reap(&fx).await;
        assert_eq!(inbox_row(&fx, seq).state, "accepted");

        std::fs::write(&gate, b"1").unwrap();
        poll_until(&fx, Duration::from_secs(5), |batch| batch.prompt_completed).await;
        fx.runtime
            .owned
            .complete_local_prompt_without_advance(&fx.room_id, &fx.agent_id, Some(&fx.run_id))
            .unwrap();
        fx.runtime
            .owned
            .settle_agent_task(
                &fx.room_id,
                &fx.agent_id,
                &fx.active_prompt,
                &fx.run_id,
                false,
            )
            .unwrap();
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");

        deliver_and_reap(&fx).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
    }
}

/// Row 3324 Scenario 3 (restart of the provider): dropping `run-1` and launching `run-2` while an
/// urgent steer sits unclaimed in `run-1`'s `pending/` returns it to `pending` and delivers it
/// once on `run-2`.
#[tokio::test]
async fn row3324_provider_restart_requeues_unclaimed_antigravity_steer_for_next_run() {
    let handler = r#"        if turn_index == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "RESTART_READY"}}}})
            time.sleep(30.0)
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "RUN2_DELIVERED"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;
    let fx = setup_active_antigravity_turn("r3324-restart", None, handler, "RESTART_READY").await;
    let payload = "ROW3324_PROVIDER_RESTART_MSG";
    let seq = enqueue_urgent_peer_message(&fx, "occ-restart", payload);
    deliver_and_reap(&fx).await;
    assert_eq!(inbox_row(&fx, seq).state, "accepted");

    let claimed_payload = "ROW3324_PROVIDER_RESTART_CLAIMED_MSG";
    let claimed_seq = enqueue_urgent_peer_message(&fx, "occ-restart-claimed", claimed_payload);
    deliver_and_reap(&fx).await;
    assert_eq!(inbox_row(&fx, claimed_seq).state, "accepted");
    assert_ne!(
        inbox_row(&fx, seq).prompt_id,
        inbox_row(&fx, claimed_seq).prompt_id,
        "each steer must have its own prompt_id so claiming one leaves the other unclaimed"
    );
    assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 0);

    // Simulate hook positively claiming the second steer right before the provider exits and
    // liveness reconciliation clears the runtime slot BEFORE settlement runs.
    let claimed_prompt_id = inbox_row(&fx, claimed_seq)
        .prompt_id
        .clone()
        .expect("claimed steer prompt_id");
    let hook_dir = fx
        .runtime
        .owned
        .provider_store
        .get_run(&fx.run_id)
        .unwrap()
        .process_environment()
        .get(crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
        .cloned()
        .expect("steer hook dir");
    std::fs::write(
        std::path::Path::new(&hook_dir)
            .join("taken")
            .join("00000000000000000001.json"),
        serde_json::json!({"promptId": claimed_prompt_id}).to_string(),
    )
    .expect("write taken receipt before clear_runtime");

    fx.runtime.owned.provider_store.clear_runtime(&fx.run_id);
    // Also drain the in-memory preserved map to prove settlement still reconciles on-disk
    // taken/ receipts via run.process_environment()[ANTIGRAVITY_STEER_HOOK_DIR_ENV] when the
    // runtime slot and in-memory maps are both gone (e.g. crash/restart or transient DB error).
    let _ = fx
        .runtime
        .owned
        .provider_store
        .take_antigravity_claimed_steers(&fx.run_id);
    assert!(
        std::path::Path::new(&hook_dir).exists(),
        "hook dir with unreconciled taken/ receipt must survive clear_runtime"
    );
    fx.runtime
        .fail_owned_provider_prompt_with_termination_if_matches(
            &fx.room_id,
            &fx.run_id,
            "provider restarted",
            false,
            Some(fx.active_prompt.id()),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        !std::path::Path::new(&hook_dir).exists(),
        "hook dir must be cleaned up once all receipts commit and the runtime slot is gone"
    );
    let _ = fx
        .runtime
        .owned
        .provider_store
        .terminate_run_provider_only(&fx.room_id, &fx.run_id);

    let run2_prompts_log = fx._script_dir.path().join("prompts-run2.jsonl");
    attach_fresh_mock_run(
        &fx,
        "run-r3324-restart-2",
        "r3324-restart-run2",
        &run2_prompts_log,
    )
    .await;

    assert_eq!(
        inbox_row(&fx, seq).state,
        "pending",
        "unclaimed steer from dropped run-1 must return to pending across provider restart"
    );
    assert_eq!(
        inbox_row(&fx, claimed_seq).state,
        "acknowledged",
        "hook-claimed steer must be preserved across clear_runtime teardown and settled without requeue"
    );
    assert_eq!(
        inbox_row(&fx, claimed_seq).prompt_id.as_deref(),
        Some(claimed_prompt_id.as_str()),
        "hook-claimed steer must keep its run-1 prompt_id"
    );

    deliver_and_reap(&fx).await;
    wait_for_prompt_delivery_count(&run2_prompts_log, payload, 1).await;
    assert_eq!(count_prompt_deliveries(&run2_prompts_log, payload), 1);
    assert_eq!(
        std::fs::read_to_string(&run2_prompts_log)
            .unwrap_or_default()
            .lines()
            .count(),
        1,
        "only the requeued unclaimed steer should dispatch a prompt on run-2"
    );
    assert_eq!(
        inbox_row(&fx, claimed_seq).state,
        "acknowledged",
        "hook-claimed steer must remain acknowledged after run-2 delivery"
    );
    assert_eq!(
        inbox_row(&fx, claimed_seq).prompt_id.as_deref(),
        Some(claimed_prompt_id.as_str()),
        "hook-claimed steer must not be re-dispatched on run-2"
    );
    assert_ne!(
        inbox_row(&fx, seq).prompt_id.as_deref(),
        Some(claimed_prompt_id.as_str()),
        "requeued unclaimed steer must dispatch under a new run-2 prompt_id"
    );
    assert_eq!(
        inbox_row(&fx, claimed_seq).provider_run_id.as_deref(),
        Some(fx.run_id.as_str()),
        "hook-claimed steer must stay bound to run-1 and never re-bind to run-2"
    );
    assert_eq!(
        inbox_row(&fx, seq).provider_run_id.as_deref(),
        Some("run-r3324-restart-2"),
        "unclaimed steer must re-bind to run-2"
    );

    deliver_and_reap(&fx).await;
    assert_eq!(count_prompt_deliveries(&run2_prompts_log, payload), 1);
}

/// Row 3324 Scenario 4 (turn paused by the provider's own timer): failing to resume a schedule
/// pause with an unclaimed steer returns it to `pending` so it arrives once on the next turn;
/// succeeding on resume delivers it once via `session/prompt` and not twice.
#[tokio::test]
async fn row3324_timer_paused_turn_requeues_unclaimed_steer_on_failed_resume_and_not_when_resumed()
{
    let schedule_handler = |marker: &str, call_id: &str, task_id: &str| {
        format!(
            r#"        text = json.dumps(params.get("prompt") or [])
        if "START_TURN_1" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "{call_id}", "name": "schedule", "status": "in_progress", "args": {{"DurationSeconds": 120, "Prompt": "timer wake"}}}}}}}})
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "{call_id}", "status": "completed", "rawOutput": {{"taskId": "{task_id}"}}}}}}}})
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "{marker}"}}}}}}}})
            time.sleep(30.0)
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "RESUMED_OK"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})"#
        )
    };

    // (A) Resume fails on schedule pause -> steer returns to pending -> delivered once on next turn.
    {
        let flag_dir = crate::test_temp_dir::TestTempDir::new("r3324-pause-fail-flag");
        let fail_resume_once = flag_dir.path().join("fail-resume-once");
        std::fs::write(&fail_resume_once, b"1").unwrap();
        let handler = schedule_handler("PAUSE_FAIL_READY", "call_sched_p4", "sched-p4-1");
        let fx = setup_active_antigravity_turn(
            "r3324-pause-fail",
            Some(&fail_resume_once),
            &handler,
            "PAUSE_FAIL_READY",
        )
        .await;
        let payload = "ROW3324_TIMER_PAUSE_FAIL_MSG";
        let seq = enqueue_urgent_peer_message(&fx, "occ-pause-fail", payload);

        deliver_and_reap(&fx).await;
        assert_eq!(inbox_row(&fx, seq).state, "accepted");
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 0);

        std::fs::write(fx.hook_root.join("continuation-paused"), b"1").unwrap();
        poll_until(&fx, Duration::from_secs(8), |batch| batch.prompt_completed).await;
        fx.runtime
            .owned
            .complete_local_prompt_without_advance(&fx.room_id, &fx.agent_id, Some(&fx.run_id))
            .unwrap();
        fx.runtime
            .owned
            .settle_agent_task(
                &fx.room_id,
                &fx.agent_id,
                &fx.active_prompt,
                &fx.run_id,
                false,
            )
            .unwrap();
        assert_eq!(
            inbox_row(&fx, seq).state,
            "pending",
            "unclaimed steer after failed schedule-pause resume must return to pending"
        );
        let _ = fx
            .runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&fx.room_id, &fx.run_id);
        attach_fresh_mock_run(
            &fx,
            "run-r3324-pause-fail-2",
            "r3324-pause-fail-2",
            &fx.prompts_log,
        )
        .await;

        deliver_and_reap(&fx).await;
        wait_for_prompt_delivery_count(&fx.prompts_log, payload, 1).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
    }

    // (B) Control: schedule pause resume SUCCEEDS -> stays acknowledged, delivered once not twice.
    {
        let handler = schedule_handler("PAUSE_OK_READY", "call_sched_p4b", "sched-p4b-1");
        let fx =
            setup_active_antigravity_turn("r3324-pause-ok", None, &handler, "PAUSE_OK_READY").await;
        let payload = "ROW3324_TIMER_PAUSE_RESUMED_ONCE";
        let seq = enqueue_urgent_peer_message(&fx, "occ-pause-ok", payload);

        deliver_and_reap(&fx).await;
        assert_eq!(inbox_row(&fx, seq).state, "accepted");

        std::fs::write(fx.hook_root.join("continuation-paused"), b"1").unwrap();
        poll_until(&fx, Duration::from_secs(8), |batch| batch.prompt_completed).await;
        fx.runtime
            .owned
            .complete_local_prompt_without_advance(&fx.room_id, &fx.agent_id, Some(&fx.run_id))
            .unwrap();
        fx.runtime
            .owned
            .settle_agent_task(
                &fx.room_id,
                &fx.agent_id,
                &fx.active_prompt,
                &fx.run_id,
                false,
            )
            .unwrap();
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");

        deliver_and_reap(&fx).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
    }
}

/// Row 3324 V2 Test 1: two independent runtimes in the same process must never steal or drop
/// each other's steers.
#[tokio::test]
async fn row3324_two_runtimes_in_one_process_do_not_steal_each_others_steers() {
    let handler = r#"        if turn_index == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "TWO_RT_READY"}}}})
            for cancel_line in sys.stdin:
                cancel_msg = json.loads(cancel_line.strip())
                if cancel_msg.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    break
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NEXT_TURN_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;

    let fx_a = setup_active_antigravity_turn("r3324-two-rt-a", None, handler, "TWO_RT_READY").await;
    let fx_b = setup_active_antigravity_turn("r3324-two-rt-b", None, handler, "TWO_RT_READY").await;

    let payload_a = "ROW3324_TWO_RUNTIMES_A_MSG";
    let seq_a = enqueue_urgent_peer_message(&fx_a, "occ-two-rt-a", payload_a);
    deliver_and_reap(&fx_a).await;
    assert_eq!(count_prompt_deliveries(&fx_a.prompts_log, payload_a), 0);

    // Abort Runtime A's provider turn (before Runtime A settles its task), then let Runtime B
    // run its own job reap / reconciliation in the same process.
    let task_a = fx_a
        .runtime
        .owned
        .durable_state_store
        .agent_turn_task(&fx_a.room_id, &fx_a.agent_id, fx_a.active_prompt.id())
        .unwrap()
        .expect("task A");
    fx_a.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::NoteTurnCancel {
            task: task_a.task_id,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Agent,
        })
        .unwrap();
    let _ = fx_a
        .runtime
        .owned
        .cancel_active_prompt_only(&fx_a.room_id, &fx_a.agent_id);
    fx_a.runtime
        .owned
        .provider_store
        .enqueue_structured_prompt_abort(
            fx_a.room_id.clone(),
            fx_a.run_id.clone(),
            fx_a.active_prompt.id().to_string(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while fx_a
        .runtime
        .owned
        .provider_store
        .drain_finished_structured_prompt_abort_jobs()
        .is_empty()
    {
        assert!(Instant::now() < deadline, "abort A timed out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Runtime B reaps jobs in the same process; it must not steal Runtime A's unclaimed steer.
    let _ = fx_b.runtime.owned.reap_structured_prompt_jobs();

    // Now Runtime A settles its stopped turn.
    let _ = fx_a.runtime.owned.settle_stopped_agent_task(
        &fx_a.room_id,
        &fx_a.agent_id,
        &fx_a.active_prompt,
        &fx_a.run_id,
    );
    assert_eq!(
        inbox_row(&fx_a, seq_a).state,
        "pending",
        "Runtime B reaping in the same process must never drop Runtime A's unclaimed steer"
    );

    deliver_and_reap(&fx_a).await;
    wait_for_prompt_delivery_count(&fx_a.prompts_log, payload_a, 1).await;
    assert_eq!(count_prompt_deliveries(&fx_a.prompts_log, payload_a), 1);

    stop_active_turn(&fx_b).await;
}

/// Row 3324 V2 Test 2: a leased (borrowed) Antigravity agent whose worker turn ends before the
/// hook claims a steer returns that steer to `pending` on home.
#[tokio::test]
async fn row3324_leased_antigravity_unclaimed_steer_requeues_on_home_and_claimed_does_not() {
    use crate::transport::relay_peer::{
        RelayPeerEvent, RelayProjectedCompletion, RemoteGitTurnContext, RELAY_PEER_PROTOCOL_VERSION,
    };

    let handler = r#"        if turn_index == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LEASED_READY"}}}})
            for cancel_line in sys.stdin:
                cancel_msg = json.loads(cancel_line.strip())
                if cancel_msg.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    break
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LEASED_TURN2_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;

    // Start a real in-process relay server for authentic home <-> worker SteerLeasedPrompt delivery.
    let relay_server =
        chariox_relay::server::RelayServer::new(chariox_relay::config::RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: Some("r3324-secret".to_string()),
        });
    let relay_listener = relay_server.bind_listener().await.unwrap();
    let relay_addr = relay_listener.local_addr().unwrap();
    let relay_registry = relay_server.registry();
    let (relay_shutdown_tx, relay_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let relay_task = tokio::spawn(async move {
        let _ = relay_server
            .run_listener_until(relay_listener, async {
                let _ = relay_shutdown_rx.await;
            })
            .await;
    });
    let relay_url = format!("ws://{}:{}", relay_addr.ip(), relay_addr.port());

    let worktree = crate::test_support::TestWorktree::new("r3324-leased-501");
    let script_dir = crate::test_temp_dir::TestTempDir::new("r3324-leased-501");
    let prompts_log = script_dir.path().join("worker-prompts.jsonl");
    let script_path = write_mock_acp_script(
        script_dir.path(),
        "r3324-leased-501",
        &prompts_log,
        None,
        handler,
    );

    // Home kernel
    let mut home_config = crate::config::DaemonConfig::for_tests();
    home_config.daemon_id = "r3324-leased-home".to_string();
    home_config.host_machine_id = "r3324-leased-home-machine".to_string();
    home_config.room_agent_tools = true;
    home_config.relay_url = Some(relay_url.clone());
    home_config.relay_token = Some("r3324-secret".to_string());
    home_config.relay_heartbeat_ms = 50;
    let home_daemon_id = home_config.daemon_id.clone();
    let mut home_app = DaemonApp::bootstrap(home_config.clone()).unwrap();
    let (session, sender) = crate::app::KernelSessionService::new(&mut home_app)
        .create_session(worktree.session_request())
        .unwrap();
    let home_room = session.id().to_string();
    let sender_id = sender.id().to_string();
    let home_agent = crate::app::KernelSessionService::new(&mut home_app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&home_room, "antigravity")
                .with_alias("r3324-leased-target")
                .with_model("gemini-test"),
        )
        .unwrap();
    let home_agent_id = home_agent.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut home_app)
        .attach(crate::attachment::AttachRequest::new(
            &home_room,
            "owner-cli",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();

    // Worker kernel
    let mut worker_config = crate::config::DaemonConfig::for_tests();
    worker_config.daemon_id = "r3324-leased-worker".to_string();
    worker_config.host_machine_id = "r3324-leased-worker-machine".to_string();
    worker_config.accept_remote_leases = true;
    worker_config.relay_url = Some(relay_url.clone());
    worker_config.relay_token = Some("r3324-secret".to_string());
    worker_config.relay_heartbeat_ms = 50;
    let worker_id = worker_config.daemon_id.clone();
    let worker_machine_id = worker_config.host_machine_id.clone();
    let worker_app = DaemonApp::bootstrap(worker_config).unwrap();
    let worker_profile = crate::test_support::authenticate_provider_account(
        &worker_app.provider_account_profile_registry(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        "antigravity",
        "default",
    )
    .unwrap();
    let worker_relay = worker_app.relay_client_state();
    let worker_app = Arc::new(Mutex::new(worker_app));
    let worker_router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity(worker_app.clone(), 2),
    );
    let worker_catalog_req = crate::local::GetProviderCatalogRequest {
        provider: Some("antigravity".to_string()),
        account_profiles: BTreeMap::from([(
            "antigravity".to_string(),
            worker_profile.profile_id.clone(),
        )]),
        ..Default::default()
    };
    let worker_catalog_key = crate::runtime::provider_catalog_control::provider_catalog_cache_key(
        crate::session::DEFAULT_LOCAL_USER_ID,
        &worker_catalog_req,
    );
    let worker_catalog = crate::provider::OpenCodeProviderCatalog {
        all: vec![crate::provider::OpenCodeProviderInfo {
            id: "antigravity".to_string(),
            name: "antigravity".to_string(),
            remote_machine_aliases: Vec::new(),
            models: BTreeMap::from([(
                "gemini-test".to_string(),
                crate::provider::OpenCodeProviderModel {
                    id: "gemini-test".to_string(),
                    name: "gemini-test".to_string(),
                    status: "active".to_string(),
                    aliases: Vec::new(),
                    limit: None,
                    variants: BTreeMap::new(),
                    service_tiers: Vec::new(),
                    default_service_tier: None,
                },
            )]),
        }],
        default: BTreeMap::from([("antigravity".to_string(), "gemini-test".to_string())]),
        connected: vec!["antigravity".to_string()],
    };
    worker_router
        .runtime_state()
        .owned
        .provider_catalog_projection
        .update_scoped(&worker_catalog_key, worker_catalog);
    let (worker_shutdown_tx, worker_shutdown_rx) = tokio::sync::watch::channel(false);
    let worker_connector = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router(
            Arc::clone(&worker_router),
            worker_relay,
            worker_shutdown_rx,
        ),
    );
    let reg_deadline = Instant::now() + Duration::from_secs(5);
    while relay_registry.read().await.daemon(&worker_id).is_none() {
        assert!(
            Instant::now() < reg_deadline,
            "worker did not register on relay"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let home_relay = home_app.relay_client_state();
    let home_app = Arc::new(Mutex::new(home_app));
    let home_router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity(home_app.clone(), 2),
    );
    let (home_shutdown_tx, home_shutdown_rx) = tokio::sync::watch::channel(false);
    let home_connector = tokio::spawn(
        crate::transport::relay_client::run_daemon_relay_connector_with_router(
            Arc::clone(&home_router),
            home_relay,
            home_shutdown_rx,
        ),
    );
    let home_reg_deadline = Instant::now() + Duration::from_secs(5);
    while relay_registry
        .read()
        .await
        .daemon(&home_daemon_id)
        .is_none()
    {
        assert!(
            Instant::now() < home_reg_deadline,
            "home did not register on relay"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (home_config_proj, home_inventory_proj, home_relay_cfg) = {
        let guard = home_app.lock().await;
        let cfg_proj = guard.config_projection_store();
        let cfg = cfg_proj.snapshot();
        (
            cfg_proj,
            guard.remote_relay_inventory_projection_store(),
            cfg,
        )
    };
    crate::transport::relay_client::refresh_remote_inventory_projection(
        home_config_proj,
        home_inventory_proj,
        None,
    )
    .await
    .expect("home remote inventory must discover worker peer key");
    let home_runtime = home_router.runtime_state();

    // Create the execution lease and leased agent through the real relay so the worker binds
    // home's exact LeaseCallerBinding before SteerLeasedPrompt arrives.
    let worker_target = chariox_relay::protocol::ClientTarget {
        daemon_id: Some(worker_id.clone()),
        daemon_alias: None,
    };
    let lease = match home_runtime
        .owned
        .relay_peer_client
        .send_peer_request(
            crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
            &home_relay_cfg,
            worker_target.clone(),
            crate::transport::relay_peer::RelayPeerRequest::CreateExecutionLease {
                home_kernel_id: home_daemon_id.clone(),
                home_session_id: home_room.clone(),
                home_agent_id: home_agent_id.clone(),
                home_agent_metaagent: false,
                owner_user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            },
            crate::transport::relay_ports::PeerRequestTimeout::Fixed(Duration::from_secs(10)),
            None,
        )
        .await
        .expect("CreateExecutionLease over real relay")
    {
        crate::transport::relay_peer::RelayPeerResponse::ExecutionLeaseCreated {
            lease, ..
        } => lease,
        other => panic!("unexpected CreateExecutionLease response: {other:?}"),
    };
    let leased = match home_runtime
        .owned
        .relay_peer_client
        .send_peer_request(
            crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
            &home_relay_cfg,
            worker_target,
            crate::transport::relay_peer::RelayPeerRequest::SpawnLeasedAgent {
                lease_id: lease.id.clone(),
                provider: "antigravity".to_string(),
                account_profile: worker_profile.profile_id.clone(),
                model: Some("gemini-test".to_string()),
                effort: None,
                service_tier: None,
                service_tier_inherited: None,
                execution_mode: None,
                permission_level: None,
                workspace_live_sync_mode: None,
                worktree_id: None,
                worktree_placement: None,
            },
            crate::transport::relay_ports::PeerRequestTimeout::Fixed(Duration::from_secs(10)),
            None,
        )
        .await
        .expect("SpawnLeasedAgent over real relay")
    {
        crate::transport::relay_peer::RelayPeerResponse::LeasedAgentSpawned { leased_agent } => {
            leased_agent
        }
        other => panic!("unexpected SpawnLeasedAgent response: {other:?}"),
    };

    // Attach our real mock Antigravity ACP run to the leased agent on the worker and start Turn 1.
    let worker_run_id = format!("worker-ag-run-{}", leased.id);
    let (worker_run, worker_hook_root) = build_mock_antigravity_run(
        &worker_run_id,
        &leased.backing_session_id,
        &leased.backing_agent_id,
        &worker_profile.profile_id,
        &script_path,
        worktree.path(),
    );
    let worker_binding = initialize_antigravity_runtime(&worker_run).expect("init worker agy");
    let (backing_turn1, worker_dispatch) = {
        let mut guard = worker_app.lock().await;
        guard
            .providers_mut()
            .insert_run_for_test(worker_run.clone());
        guard
            .providers_mut()
            .apply_runtime_binding(
                &worker_run_id,
                ProviderRuntimeBinding::Antigravity(worker_binding),
            )
            .unwrap();
        guard.update_provider_run_projection(worker_run.clone());
        let prepared = crate::app::RemoteLeaseRuntime::new(&mut guard)
            .prepare_leased_prompt_submission(
                &leased.id,
                "START_TURN_1",
                "",
                Vec::new(),
                None,
                Some(RemoteGitTurnContext {
                    home_session_id: home_room.clone(),
                    home_agent_id: home_agent_id.clone(),
                    home_prompt_id: "home-turn-1".to_string(),
                    home_turn_id: "home-turn-1".to_string(),
                    source_attachment_id: None,
                    workspace_live_sync_mode: None,
                    prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                    external_provider: None,
                    external_provider_session_id: None,
                    external_provider_turn_id: None,
                    prompt_summary: "initial leased work".to_string(),
                }),
                Vec::new(),
                crate::extension::RemoteExtensionManifest::default(),
                Default::default(),
            )
            .unwrap();
        let (_, outcome, worker_dispatch) = crate::app::RemoteLeaseRuntime::new(&mut guard)
            .finish_prepared_leased_prompt_submission_holding_dispatch(
                prepared,
                worker_run_id.clone(),
            )
            .unwrap();
        let crate::session::PromptSubmissionOutcome::Started {
            prompt: backing_turn1,
        } = outcome
        else {
            panic!("expected worker Started, got {outcome:?}");
        };
        (
            backing_turn1,
            worker_dispatch.expect("worker structured dispatch"),
        )
    };
    assert!(worker_router
        .runtime_state()
        .enqueue_prompt_dispatch_with_acceptance(&worker_dispatch)
        .await
        .unwrap());

    // Wait for worker Turn 1 to report ready on the mock ACP child
    let ready_deadline = Instant::now() + Duration::from_secs(8);
    let mut worker_ready = false;
    while Instant::now() < ready_deadline && !worker_ready {
        let _ = worker_router
            .runtime_state()
            .owned
            .provider_store
            .enqueue_structured_output_poll(&worker_run_id);
        tokio::time::sleep(Duration::from_millis(25)).await;
        for job in worker_router
            .runtime_state()
            .owned
            .provider_store
            .drain_finished_structured_output_poll_jobs_for_run(&worker_run_id)
        {
            if let Ok(Some(batch)) = job.result {
                if batch
                    .chunks
                    .iter()
                    .any(|c| String::from_utf8_lossy(&c.bytes).contains("LEASED_READY"))
                {
                    worker_ready = true;
                }
            }
        }
    }
    assert!(
        worker_ready,
        "worker mock Antigravity child must emit LEASED_READY"
    );

    // Start Home Turn 1 and bind the leased execution
    let home_turn1 = crate::session::PromptQueueItem::new(
        "home-turn-1",
        attachment.id(),
        &home_agent_id,
        "initial leased work",
        crate::session::PromptStatus::Running,
    );
    let home_turn1 = {
        let mut guard = home_app.lock().await;
        let home_turn1 = match guard
            .prompt_owner_submit_prepared_prompt(&home_room, home_turn1, false)
            .unwrap()
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            other => panic!("expected home Started, got {other:?}"),
        };
        guard
            .mark_active_prompt_delivery(
                &home_room,
                &home_agent_id,
                home_turn1.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(worker_run_id.clone()),
                None,
            )
            .unwrap();
        home_turn1
    };
    let projected_run =
        crate::provider::projected_leased_provider_run_id(&leased.id, &worker_run_id);
    let binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: worker_id.clone(),
        worker_machine_id,
        execution_lease_id: lease.id.clone(),
        leased_agent_id: leased.id.clone(),
        active_worker_provider_run_id: Some(worker_run_id.clone()),
        relay_url: Some(relay_url),
        relay_token: Some("r3324-secret".into()),
        relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
        worker_worktree_id: None,
    };
    home_runtime
        .owned
        .agent_store
        .bind_remote_execution(&home_agent_id, binding.clone())
        .unwrap();
    home_runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: home_room.clone(),
            agent: home_agent_id.clone(),
            prompt: home_turn1.id().into(),
            run: Some(projected_run.clone()),
            now: unix_epoch_ms(),
        })
        .unwrap();

    // (A) Enqueue urgent peer message 1 on HOME -> steers into WORKER's pending/ -> worker hook
    // CLAIMS it -> worker records positive claim and projects it home mid-turn!
    let claimed_payload = "ROW3324_LEASED_CLAIMED_MSG";
    let mut ev_claimed = crate::durable_state::agent_lifecycle::occurrence(
        &home_room,
        &home_agent_id,
        &sender_id,
        "occ-leased-claimed",
        "message",
        serde_json::json!({
            "message": claimed_payload,
            "sender_room_id": home_room,
            "sender_agent_id": sender_id,
            "sender_alias": "peer-sender",
            "reply_requested": false,
        }),
    );
    ev_claimed.urgent = true;
    let crate::durable_state::agent_lifecycle::Outcome::Event(ev_claimed) = home_runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(ev_claimed))
        .unwrap()
    else {
        panic!("expected Event");
    };
    let seq_claimed = ev_claimed.sequence;

    home_runtime
        .deliver_agent_inbox(&home_room, &home_agent_id)
        .await
        .unwrap();
    let (claimed_before, _) = home_runtime
        .owned
        .durable_state_store
        .agent_inbox_event(seq_claimed)
        .unwrap()
        .expect("claimed row");
    assert_eq!(
        claimed_before.state, "accepted",
        "leased Antigravity steer must stay accepted until worker hook claims it"
    );
    let claimed_home_prompt_id = claimed_before.prompt_id.clone().expect("steered prompt_id");

    // Run real steer_hook.mjs on worker_hook_root -> claims pending/ and writes taken/.
    let hook_out = run_steer_hook(
        &worker_hook_root,
        serde_json::json!({ "hookEventName": "PreInvocation" }),
    );
    assert!(
        hook_out.to_string().contains(claimed_payload),
        "worker hook must claim the steered message: {hook_out}"
    );
    // Poll worker structured output so worker persists the claimed steer durably.
    let worker_poll_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = worker_router
            .runtime_state()
            .owned
            .provider_store
            .enqueue_structured_output_poll(&worker_run_id);
        tokio::time::sleep(Duration::from_millis(25)).await;
        for job in worker_router
            .runtime_state()
            .owned
            .provider_store
            .drain_finished_structured_output_poll_jobs_for_run(&worker_run_id)
        {
            if let Ok(Some(batch)) = job.result {
                let _ = worker_router
                    .runtime_state()
                    .apply_owned_structured_output_batch(
                        &leased.backing_session_id,
                        &worker_run_id,
                        Vec::new(),
                        batch,
                    )
                    .await;
            }
        }
        let recorded = worker_router
            .runtime_state()
            .owned
            .durable_state_store
            .provider_claimed_steers(&worker_run_id, backing_turn1.id())
            .unwrap();
        if recorded.contains(&claimed_home_prompt_id) {
            break;
        }
        assert!(
            Instant::now() < worker_poll_deadline,
            "worker must durably record claimed leased steer prompt id"
        );
    }
    assert!(
        crate::provider::antigravity_runtime::read_claimed_steer_prompt_ids(&worker_hook_root)
            .is_empty(),
        "leased steer receipt must unlink once record_provider_claimed_steers commits"
    );

    // Drain real mid-turn projection on worker and project it onto home -> seq_claimed settles
    // to `acknowledged` immediately!
    let mid_projection = {
        let mut guard = worker_app.lock().await;
        crate::app::RemoteLeaseRuntime::new(&mut guard)
            .drain_leased_runtime_projection(&leased.id, &worker_run_id, false)
            .unwrap()
            .expect("worker must emit mid-turn projection carrying claimed_steer_prompt_ids")
    };
    let RelayPeerEvent::LeasedRuntimeProjection {
        claimed_steer_prompt_ids: ref projected_claims,
        ..
    } = mid_projection.1;
    assert_eq!(
        projected_claims,
        &vec![claimed_home_prompt_id.clone()],
        "worker LeasedRuntimeProjection must carry the hook-claimed home steer prompt id"
    );
    let mid_authority = crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
        peer: crate::runtime::relay_peer_authority::test_peer_authority(&worker_id),
        expected_binding: Some(binding.clone()),
        expected_prompt_id: Some(home_turn1.id().to_string()),
        held_provider_run_id: None,
    };
    home_runtime
        .project_remote_runtime_projection_event(mid_authority, mid_projection.1)
        .await
        .unwrap();
    let (claimed_after_mid, _) = home_runtime
        .owned
        .durable_state_store
        .agent_inbox_event(seq_claimed)
        .unwrap()
        .expect("claimed row after mid-turn projection");
    assert_eq!(
        claimed_after_mid.state, "acknowledged",
        "home must acknowledge leased steer once worker projects its positive hook claim"
    );

    // (B) Enqueue urgent peer message 2 on HOME -> steers into WORKER's pending/ -> NEVER claimed!
    let payload = "ROW3324_LEASED_UNCLAIMED_MSG";
    let mut ev = crate::durable_state::agent_lifecycle::occurrence(
        &home_room,
        &home_agent_id,
        &sender_id,
        "occ-leased-unclaimed",
        "message",
        serde_json::json!({
            "message": payload,
            "sender_room_id": home_room,
            "sender_agent_id": sender_id,
            "sender_alias": "peer-sender",
            "reply_requested": false,
        }),
    );
    ev.urgent = true;
    let crate::durable_state::agent_lifecycle::Outcome::Event(ev) = home_runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(ev))
        .unwrap()
    else {
        panic!("expected Event");
    };
    let seq = ev.sequence;

    home_runtime
        .deliver_agent_inbox(&home_room, &home_agent_id)
        .await
        .unwrap();
    assert!(
        std::fs::read_dir(worker_hook_root.join("pending"))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".json")),
        "worker pending/ must hold the unclaimed steer file"
    );

    // Worker aborts/ends Turn 1 WITHOUT hook claiming pending/
    worker_router
        .runtime_state()
        .owned
        .provider_store
        .enqueue_structured_prompt_abort(
            leased.backing_session_id.clone(),
            worker_run_id.clone(),
            backing_turn1.id().to_string(),
        )
        .unwrap();
    let abort_deadline = Instant::now() + Duration::from_secs(5);
    while worker_router
        .runtime_state()
        .owned
        .provider_store
        .drain_finished_structured_prompt_abort_jobs()
        .is_empty()
    {
        assert!(Instant::now() < abort_deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = worker_router
        .runtime_state()
        .owned
        .reap_structured_prompt_jobs();

    // Home receives the Turn 1 completion projection from worker and settles Turn 1.
    let worker_recorded_claims = worker_router
        .runtime_state()
        .owned
        .durable_state_store
        .provider_claimed_steers(&worker_run_id, backing_turn1.id())
        .unwrap();
    assert_eq!(
        worker_recorded_claims,
        vec![claimed_home_prompt_id.clone()],
        "worker durable claims must contain ONLY the hook-claimed steer, never the unclaimed one"
    );
    let authority = crate::runtime::relay_peer_authority::RemoteProjectionAuthority {
        peer: crate::runtime::relay_peer_authority::test_peer_authority(&worker_id),
        expected_binding: Some(binding),
        expected_prompt_id: Some(home_turn1.id().to_string()),
        held_provider_run_id: None,
    };
    let event = RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id: home_room.clone(),
        home_agent_id: home_agent_id.clone(),
        provider_run_id: worker_run_id.clone(),
        provider_run: None,
        prompts: Vec::new(),
        output_chunks: Vec::new(),
        notices: Vec::new(),
        completions: vec![RelayProjectedCompletion {
            model_usage: Vec::new(),
            background_notifications: Vec::new(),
            message_id: "worker-turn-1-end".into(),
            completed_at_ms: unix_epoch_ms(),
            home_prompt_id: Some(home_turn1.id().to_string()),
            provider_termination: None,
            failure: None,
        }],
        claimed_steer_prompt_ids: worker_recorded_claims,
    };
    home_runtime
        .project_remote_runtime_projection_event(authority, event)
        .await
        .unwrap();

    let (row_claimed, _) = home_runtime
        .owned
        .durable_state_store
        .agent_inbox_event(seq_claimed)
        .unwrap()
        .expect("home claimed inbox row");
    assert_eq!(
        row_claimed.state, "acknowledged",
        "hook-claimed steer on leased Antigravity worker must stay acknowledged after turn end"
    );
    let (row, _) = home_runtime
        .owned
        .durable_state_store
        .agent_inbox_event(seq)
        .unwrap()
        .expect("home unclaimed inbox row");
    assert_eq!(
        row.state, "pending",
        "unclaimed steer on a leased Antigravity worker must return to pending on home"
    );

    let _ = home_shutdown_tx.send(true);
    let _ = home_connector.await;
    let _ = worker_shutdown_tx.send(true);
    let _ = worker_connector.await;
    let _ = relay_shutdown_tx.send(());
    let _ = relay_task.await;
}

/// Row 3324 V2 Test 3: a borrowed Antigravity agent running on a v26 worker (relay peer 494)
/// must neither lose a message nor receive it twice — home defers the urgent message to the
/// agent's next turn instead of mid-turn steering into 494's unconfirmed hook channel.
#[tokio::test]
async fn row3324_leased_antigravity_peer_494_worker_defers_steer_to_next_turn_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Bind a real local TCP listener as the relay URL to observe any mid-turn steer dial attempt.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay_url = format!("ws://{}:{}", addr.ip(), addr.port());
    let dial_count = Arc::new(AtomicUsize::new(0));
    let accept_task = tokio::spawn({
        let dial_count = Arc::clone(&dial_count);
        async move {
            while let Ok((stream, _)) = listener.accept().await {
                dial_count.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        }
    });

    let worktree = crate::test_support::TestWorktree::new("r3324-leased-494");
    let mut home_config = crate::config::DaemonConfig::for_tests();
    home_config.room_agent_tools = true;
    home_config.relay_url = Some(relay_url.clone());
    home_config.relay_token = Some("token-494".to_string());
    let mut home_app = DaemonApp::bootstrap(home_config).unwrap();
    let (session, sender) = crate::app::KernelSessionService::new(&mut home_app)
        .create_session(worktree.session_request())
        .unwrap();
    let home_room = session.id().to_string();
    let sender_id = sender.id().to_string();
    let home_agent = crate::app::KernelSessionService::new(&mut home_app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&home_room, "antigravity")
                .with_alias("r3324-leased-494")
                .with_model("gemini-test"),
        )
        .unwrap();
    let home_agent_id = home_agent.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut home_app)
        .attach(crate::attachment::AttachRequest::new(
            &home_room,
            "owner-cli",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let home_turn1 = crate::session::PromptQueueItem::new(
        "home-494-turn-1",
        attachment.id(),
        &home_agent_id,
        "initial work on peer 494",
        crate::session::PromptStatus::Running,
    );
    let home_turn1 = match home_app
        .prompt_owner_submit_prepared_prompt(&home_room, home_turn1, false)
        .unwrap()
    {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        other => panic!("expected Started, got {other:?}"),
    };
    let worker_config = crate::config::DaemonConfig::for_tests();
    let worker_id = worker_config.daemon_id.clone();
    let worker_run_id = "worker-494-run-1".to_string();
    let leased_id = "leased-494-agent".to_string();
    home_app
        .mark_active_prompt_delivery(
            &home_room,
            &home_agent_id,
            home_turn1.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker_run_id.clone()),
            None,
        )
        .unwrap();
    let home_app = Arc::new(Mutex::new(home_app));
    let home_router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(home_app.clone(), 2);
    let home_runtime = home_router.runtime_state();
    home_runtime
        .owned
        .agent_store
        .bind_remote_execution(
            &home_agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker_id.clone(),
                worker_machine_id: worker_config.host_machine_id.clone(),
                execution_lease_id: "lease-494".into(),
                leased_agent_id: leased_id.clone(),
                active_worker_provider_run_id: Some(worker_run_id.clone()),
                relay_url: Some(relay_url),
                relay_token: Some("token-494".into()),
                relay_peer_protocol_version: Some(494),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    home_runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: home_room.clone(),
            agent: home_agent_id.clone(),
            prompt: home_turn1.id().into(),
            run: Some(crate::provider::projected_leased_provider_run_id(
                &leased_id,
                &worker_run_id,
            )),
            now: unix_epoch_ms(),
        })
        .unwrap();

    let payload = "ROW3324_PEER_494_DEFERRED_MSG";
    let mut ev = crate::durable_state::agent_lifecycle::occurrence(
        &home_room,
        &home_agent_id,
        &sender_id,
        "occ-peer-494",
        "message",
        serde_json::json!({
            "message": payload,
            "sender_room_id": home_room,
            "sender_agent_id": sender_id,
            "sender_alias": "peer-sender",
            "reply_requested": false,
        }),
    );
    ev.urgent = true;
    let crate::durable_state::agent_lifecycle::Outcome::Event(ev) = home_runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(ev))
        .unwrap()
    else {
        panic!("expected Event");
    };
    let seq = ev.sequence;

    home_runtime
        .deliver_agent_inbox(&home_room, &home_agent_id)
        .await
        .unwrap();

    assert_eq!(
        dial_count.load(Ordering::SeqCst),
        0,
        "home must defer (not dial/steer) a leased Antigravity agent on relay peer 494"
    );
    let (row, _) = home_runtime
        .owned
        .durable_state_store
        .agent_inbox_event(seq)
        .unwrap()
        .expect("inbox row");
    assert_eq!(
        row.state, "pending",
        "peer-494 leased Antigravity urgent message must remain pending for the next turn"
    );
    assert!(
        row.attempted_at_ms.is_some(),
        "peer-494 leased Antigravity urgent message must be marked deferred (attempted_at_ms set)"
    );
    accept_task.abort();
}

/// Row 3324 V2 Test 4: if the kernel crashes (SIGKILL) between writing a steer to `pending/`
/// and a hook claiming it, restart recovery must requeue the unclaimed steer to `pending`.
#[tokio::test]
async fn row3324_kernel_crash_between_steer_send_and_claim_requeues_on_restart() {
    let handler = r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "CRASH_READY"}}}})
        time.sleep(30.0)"#;

    let worktree = crate::test_support::TestWorktree::new("r3324-crash");
    let script_dir = crate::test_temp_dir::TestTempDir::new("r3324-crash");
    let prompts_log = script_dir.path().join("prompts.jsonl");
    let script_path = write_mock_acp_script(
        script_dir.path(),
        "r3324-crash",
        &prompts_log,
        None,
        handler,
    );

    let mut config1 = crate::config::DaemonConfig::for_tests();
    config1.room_agent_tools = true;
    let mut app1 = DaemonApp::bootstrap(config1.clone()).unwrap();
    let (session, sender) = crate::app::KernelSessionService::new(&mut app1)
        .create_session(worktree.session_request())
        .unwrap();
    let room_id = session.id().to_string();
    let sender_id = sender.id().to_string();
    let agent = crate::app::KernelSessionService::new(&mut app1)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&room_id, "antigravity")
                .with_alias("r3324-crash-target")
                .with_model("gemini-test"),
        )
        .unwrap();
    let agent_id = agent.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut app1)
        .attach(crate::attachment::AttachRequest::new(
            &room_id,
            "owner-cli",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let profile = crate::test_support::authenticate_provider_account(
        &app1.provider_account_profile_registry(),
        crate::session::DEFAULT_LOCAL_USER_ID,
        "antigravity",
        "default",
    )
    .unwrap();
    let run_id = "run-r3324-crash-1".to_string();
    let (run, hook_root) = build_mock_antigravity_run(
        &run_id,
        &room_id,
        &agent_id,
        &profile.profile_id,
        &script_path,
        worktree.path(),
    );
    let binding = initialize_antigravity_runtime(&run).expect("init crash agy");
    app1.providers_mut().insert_run_for_test(run.clone());
    app1.providers_mut()
        .apply_runtime_binding(&run_id, ProviderRuntimeBinding::Antigravity(binding))
        .unwrap();
    app1.update_provider_run_projection(run.clone());
    let turn1 = crate::session::PromptQueueItem::new(
        "turn1-crash",
        attachment.id(),
        &agent_id,
        "initial work before crash",
        crate::session::PromptStatus::Running,
    );
    let active_prompt = match app1
        .prompt_owner_submit_prepared_prompt(&room_id, turn1, false)
        .unwrap()
    {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        other => panic!("expected Started, got {other:?}"),
    };
    app1.mark_active_prompt_delivery(
        &room_id,
        &agent_id,
        active_prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run_id.clone()),
        None,
    )
    .unwrap();
    let app1 = Arc::new(Mutex::new(app1));
    let runtime1 = owned_runtime_state(&app1).await;
    runtime1
        .owned
        .record_started_user_prompt(
            &room_id,
            active_prompt.source_attachment_id(),
            &active_prompt,
        )
        .unwrap();
    runtime1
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
    runtime1.owned.note_prompt_started(&run_id);
    let mut receipt = runtime1
        .owned
        .provider_store
        .enqueue_structured_prompt_submit(
            room_id.clone(),
            run_id.clone(),
            agent_id.clone(),
            active_prompt.id().to_string(),
            active_prompt.id(),
            &run,
            "START_TURN_1",
            "",
            &[],
            crate::prompt_assembly::PromptAssemblyMode::NormalProviderTurn,
            None,
            false,
            None,
        )
        .unwrap();
    let submit_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(ack) = receipt.try_recv() {
            assert_eq!(ack, crate::provider::ProviderPromptSubmitReceipt::Accepted);
            break;
        }
        assert!(Instant::now() < submit_deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = runtime1.owned.reap_structured_prompt_jobs();

    // Steer an urgent message into Turn 1 -> lands in pending/, never claimed by any hook.
    let payload = "ROW3324_CRASH_UNCLAIMED_MSG";
    let mut ev = crate::durable_state::agent_lifecycle::occurrence(
        &room_id,
        &agent_id,
        &sender_id,
        "occ-crash-unclaimed",
        "message",
        serde_json::json!({
            "message": payload,
            "sender_room_id": room_id,
            "sender_agent_id": sender_id,
            "sender_alias": "peer-sender",
            "reply_requested": false,
        }),
    );
    ev.urgent = true;
    let crate::durable_state::agent_lifecycle::Outcome::Event(ev) = runtime1
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Occur(ev))
        .unwrap()
    else {
        panic!("expected Event");
    };
    let seq = ev.sequence;
    runtime1
        .deliver_agent_inbox(&room_id, &agent_id)
        .await
        .unwrap();
    let reap_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = runtime1.owned.reap_structured_prompt_jobs();
        let (row, _) = runtime1
            .owned
            .durable_state_store
            .agent_inbox_event(seq)
            .unwrap()
            .unwrap();
        if row.state != "submitting" {
            break;
        }
        assert!(Instant::now() < reap_deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        std::fs::read_dir(hook_root.join("pending"))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".json")),
        "steer must be sitting unclaimed in pending/ at the moment of crash"
    );

    // Simulate a sudden SIGKILL where the process dies before any hook claims pending/ and
    // before any in-memory Drop/reclaim handler can run: clear pending/ so Drop does not
    // synthesize an in-memory reclaim, drop Kernel 1 without graceful settlement, then reboot
    // Kernel 2 on the exact same durable state config.
    if let Ok(entries) = std::fs::read_dir(hook_root.join("pending")) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    drop(runtime1);
    drop(app1);

    let app2 = Arc::new(Mutex::new(DaemonApp::bootstrap(config1).unwrap()));
    let runtime2 = owned_runtime_state(&app2).await;
    let mut summary = runtime2.recover_durable_runtime_after_restart().await;
    runtime2
        .cancel_unrecoverable_local_prompts_after_restart(&mut summary)
        .await;

    let (after_crash, _) = runtime2
        .owned
        .durable_state_store
        .agent_inbox_event(seq)
        .unwrap()
        .expect("row after crash recovery");
    assert_eq!(
        after_crash.state, "pending",
        "kernel crash between steer send and hook claim must requeue the steer on restart recovery"
    );
}

/// Row 3324 V2 Test 5: an urgent `child_finished` completion notice (including when batched with
/// an urgent peer message) steered into Antigravity must NOT be marked `handled` or close its
/// obligation before the hook claims it; Stop before claim returns it to `pending` with the
/// obligation still open, while hook claim settles it as `handled` and satisfies the obligation.
#[tokio::test]
async fn row3324_urgent_child_finished_steered_before_stop_requeues_without_closing_wait() {
    let handler = r#"        if turn_index == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "CHILD_FIN_READY"}}}})
            for cancel_line in sys.stdin:
                cancel_msg = json.loads(cancel_line.strip())
                if cancel_msg.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    break
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NEXT_TURN_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;

    // (A) Unclaimed urgent child_finished + urgent message dropped by Stop -> both return to
    // pending, obligation stays open, and Turn 2 delivers both once.
    {
        let fx = setup_active_antigravity_turn(
            "r3324-child-fin-unclaimed",
            None,
            handler,
            "CHILD_FIN_READY",
        )
        .await;
        fx.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: "local".into(),
                room: fx.room_id.clone(),
                agent: fx.agent_id.clone(),
                prompt: fx.active_prompt.id().into(),
                run: Some(fx.run_id.clone()),
                id: "child-task-r3324".into(),
                kind: "delegate".into(),
                resource: Some("child-agent-r3324".into()),
                now: unix_epoch_ms(),
            })
            .unwrap();
        // Record the child's source outcome so the delegate obligation enters `settling`,
        // then expire the non-urgent `source_completed` row so only the urgent `child_finished`
        // steer below is delivered.
        fx.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::SourceOutcome {
                public_answer: None,
                room: fx.room_id.clone(),
                source: "child-agent-r3324".into(),
                occurrence: "occ-source-out-a".into(),
                success: true,
                now: unix_epoch_ms(),
            })
            .unwrap();
        for existing in fx
            .runtime
            .owned
            .durable_state_store
            .agent_work_inbox(&fx.room_id, &fx.agent_id, 0, None)
            .unwrap()
        {
            fx.runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Expire {
                    room: fx.room_id.clone(),
                    agent: fx.agent_id.clone(),
                    sequence: existing.sequence,
                })
                .unwrap();
        }

        let child_payload = "ROW3324_CHILD_FINISHED_ANSWER";
        let mut child_ev = crate::durable_state::agent_lifecycle::occurrence(
            &fx.room_id,
            &fx.agent_id,
            "child-agent-r3324",
            "occ-child-fin-1",
            "child_finished",
            serde_json::json!({
                "success": true,
                "child_task_id": "child-task-r3324",
                "child_agent_id": "child-agent-r3324",
                "summary": child_payload,
            }),
        );
        child_ev.urgent = true;
        let crate::durable_state::agent_lifecycle::Outcome::Event(child_ev) = fx
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(child_ev))
            .unwrap()
        else {
            panic!("expected child_finished event");
        };
        let child_seq = child_ev.sequence;
        let msg_payload = "ROW3324_BATCHED_MSG_WITH_CHILD_FIN";
        let msg_seq = enqueue_urgent_peer_message(&fx, "occ-child-fin-msg", msg_payload);

        deliver_and_reap(&fx).await;

        // Before any hook claim, child_finished must NOT be marked handled and obligation must stay open.
        assert_ne!(
            inbox_row(&fx, child_seq).state,
            "handled",
            "unclaimed child_finished steer must not be marked handled before hook claim"
        );
        let task_before_stop = fx
            .runtime
            .owned
            .durable_state_store
            .agent_turn_task(&fx.room_id, &fx.agent_id, fx.active_prompt.id())
            .unwrap()
            .expect("parent task");
        let ob_before_stop = task_before_stop
            .obligations
            .iter()
            .find(|o| o.id == "child-task-r3324")
            .expect("delegate obligation");
        assert_eq!(
            ob_before_stop.status, "settling",
            "unclaimed child_finished must not close its settling delegate obligation before hook claim"
        );

        stop_active_turn(&fx).await;
        assert_eq!(
            inbox_row(&fx, child_seq).state,
            "pending",
            "unclaimed child_finished dropped by Stop must return to pending"
        );
        assert_eq!(
            inbox_row(&fx, msg_seq).state,
            "pending",
            "batched urgent message dropped by Stop must return to pending"
        );

        deliver_and_reap(&fx).await;
        wait_for_prompt_delivery_count(&fx.prompts_log, child_payload, 1).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, child_payload), 1);
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, msg_payload), 1);
    }

    // (B) Control: hook claims child_finished before Stop -> handled, obligation satisfied, not reverted.
    {
        let fx = setup_active_antigravity_turn(
            "r3324-child-fin-claimed",
            None,
            handler,
            "CHILD_FIN_READY",
        )
        .await;
        fx.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: "local".into(),
                room: fx.room_id.clone(),
                agent: fx.agent_id.clone(),
                prompt: fx.active_prompt.id().into(),
                run: Some(fx.run_id.clone()),
                id: "child-task-r3324-ctrl".into(),
                kind: "delegate".into(),
                resource: Some("child-agent-r3324-ctrl".into()),
                now: unix_epoch_ms(),
            })
            .unwrap();
        fx.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::SourceOutcome {
                public_answer: None,
                room: fx.room_id.clone(),
                source: "child-agent-r3324-ctrl".into(),
                occurrence: "occ-source-out-b".into(),
                success: true,
                now: unix_epoch_ms(),
            })
            .unwrap();
        for existing in fx
            .runtime
            .owned
            .durable_state_store
            .agent_work_inbox(&fx.room_id, &fx.agent_id, 0, None)
            .unwrap()
        {
            fx.runtime
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Expire {
                    room: fx.room_id.clone(),
                    agent: fx.agent_id.clone(),
                    sequence: existing.sequence,
                })
                .unwrap();
        }
        let child_payload = "ROW3324_CHILD_FINISHED_CLAIMED";
        let mut child_ev = crate::durable_state::agent_lifecycle::occurrence(
            &fx.room_id,
            &fx.agent_id,
            "child-agent-r3324-ctrl",
            "occ-child-fin-ctrl",
            "child_finished",
            serde_json::json!({
                "success": true,
                "child_task_id": "child-task-r3324-ctrl",
                "child_agent_id": "child-agent-r3324-ctrl",
                "summary": child_payload,
            }),
        );
        child_ev.urgent = true;
        let crate::durable_state::agent_lifecycle::Outcome::Event(child_ev) = fx
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(child_ev))
            .unwrap()
        else {
            panic!("expected child_finished event");
        };
        let child_seq = child_ev.sequence;

        deliver_and_reap(&fx).await;
        let hook_out = run_steer_hook(
            &fx.hook_root,
            serde_json::json!({ "hookEventName": "PreInvocation" }),
        );
        assert!(hook_out.to_string().contains(child_payload));

        stop_active_turn(&fx).await;
        assert_eq!(
            inbox_row(&fx, child_seq).state,
            "handled",
            "hook-claimed child_finished must settle handled and never revert on Stop"
        );
        let task_after = fx
            .runtime
            .owned
            .durable_state_store
            .agent_turn_task(&fx.room_id, &fx.agent_id, fx.active_prompt.id())
            .unwrap()
            .expect("parent task");
        let ob_after = task_after
            .obligations
            .iter()
            .find(|o| o.id == "child-task-r3324-ctrl")
            .expect("delegate obligation");
        assert_eq!(
            ob_after.status, "satisfied",
            "hook-claimed child_finished must satisfy its delegate obligation"
        );
    }
}

/// Row 3324 V2 Test 6: Stop racing the exact moment a hook moves a file from `pending/` to
/// `claimed/` must NEVER unlink the hook's `claimed/` file, and the message must arrive once
/// (not zero, not twice) regardless of whether the hook finishes or dies before emitting.
#[tokio::test]
async fn row3324_stop_racing_hook_claim_delivers_once_not_zero_not_twice() {
    let handler = r#"        if turn_index == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "RACE_READY"}}}})
            for cancel_line in sys.stdin:
                cancel_msg = json.loads(cancel_line.strip())
                if cancel_msg.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})
                    break
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NEXT_TURN_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})"#;

    // (A) Hook renamed pending -> claimed, and kernel runs Stop/abort right BEFORE hook reads
    // claimed/: the claimed file MUST remain intact on disk so the hook can read it and emit.
    {
        let fx =
            setup_active_antigravity_turn("r3324-claim-race-a", None, handler, "RACE_READY").await;
        let payload = "ROW3324_CLAIM_RACE_ALIVE";
        let seq = enqueue_urgent_peer_message(&fx, "occ-claim-race-a", payload);
        deliver_and_reap(&fx).await;

        let pending_file = std::fs::read_dir(fx.hook_root.join("pending"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .expect("pending steer file");
        let claimed_file = fx
            .hook_root
            .join("claimed")
            .join("000001.json.hook-in-flight");
        std::fs::rename(&pending_file, &claimed_file).unwrap();

        // Trigger Stop/abort while the hook is paused between rename(pending->claimed) and read(claimed).
        fx.runtime
            .owned
            .provider_store
            .enqueue_structured_prompt_abort(
                fx.room_id.clone(),
                fx.run_id.clone(),
                fx.active_prompt.id().to_string(),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while fx
            .runtime
            .owned
            .provider_store
            .drain_finished_structured_prompt_abort_jobs()
            .is_empty()
        {
            assert!(Instant::now() < deadline, "abort timed out");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        assert!(
            claimed_file.exists(),
            "Stop/abort must NEVER delete an in-flight hook's claimed/ file before the hook reads it"
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&claimed_file).unwrap()).unwrap();
        assert!(parsed["userMessage"].as_str().unwrap().contains(payload));
        let _ = std::fs::remove_file(&claimed_file);

        // If the hook was NOT able to emit a claim receipt before Turn 1 settled, Stop must
        // requeue the steer so it arrives ONCE (not zero times) on Turn 2.
        let task = fx
            .runtime
            .owned
            .durable_state_store
            .agent_turn_task(&fx.room_id, &fx.agent_id, fx.active_prompt.id())
            .unwrap()
            .expect("task");
        fx.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::NoteTurnCancel {
                task: task.task_id,
                initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Agent,
            })
            .unwrap();
        let _ = fx
            .runtime
            .owned
            .cancel_active_prompt_only(&fx.room_id, &fx.agent_id);
        let _ = fx.runtime.owned.settle_stopped_agent_task(
            &fx.room_id,
            &fx.agent_id,
            &fx.active_prompt,
            &fx.run_id,
        );
        assert_eq!(
            inbox_row(&fx, seq).state,
            "pending",
            "steer whose hook died before emitting a claim receipt must requeue to pending"
        );
        deliver_and_reap(&fx).await;
        wait_for_prompt_delivery_count(&fx.prompts_log, payload, 1).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 1);
    }

    // (B) Hook completes claim+emit right before Stop -> steer arrives ONCE (not twice).
    {
        let fx =
            setup_active_antigravity_turn("r3324-claim-race-b", None, handler, "RACE_READY").await;
        let payload = "ROW3324_CLAIM_RACE_EMITTED";
        let seq = enqueue_urgent_peer_message(&fx, "occ-claim-race-b", payload);
        deliver_and_reap(&fx).await;

        let hook_out = run_steer_hook(
            &fx.hook_root,
            serde_json::json!({ "hookEventName": "PreInvocation" }),
        );
        assert!(hook_out.to_string().contains(payload));

        stop_active_turn(&fx).await;
        assert_eq!(
            inbox_row(&fx, seq).state,
            "acknowledged",
            "steer claimed by hook right before Stop must stay acknowledged and not redeliver"
        );
        deliver_and_reap(&fx).await;
        assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 0);
    }
}
