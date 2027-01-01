//! Row 3324 (charioxai/tracker#2271): an urgent message steered into Antigravity counts as
//! delivered only when Antigravity really takes it (claimed by a steer hook or sent over ACP via
//! `session/prompt`). Any unclaimed steer dropped by Stop, next turn / turn end, provider restart,
//! or a schedule-paused turn returns to `pending` in `agent_inbox` and arrives with the next turn,
//! once and not twice.

use super::*;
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
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");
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
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");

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
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");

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
    assert_eq!(inbox_row(&fx, seq).state, "acknowledged");
    assert_eq!(count_prompt_deliveries(&fx.prompts_log, payload), 0);

    fx.runtime.owned.provider_store.clear_runtime(&fx.run_id);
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

    deliver_and_reap(&fx).await;
    wait_for_prompt_delivery_count(&run2_prompts_log, payload, 1).await;
    assert_eq!(count_prompt_deliveries(&run2_prompts_log, payload), 1);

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
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");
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
        assert_eq!(inbox_row(&fx, seq).state, "acknowledged");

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
