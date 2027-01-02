// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
pub mod events;
#[cfg(unix)]
mod handover;
mod lifecycle;
mod process;
pub(crate) mod protocol;
mod state;
mod steer_hooks;

#[cfg(unix)]
pub use handover::{hand_over_antigravity_runtime, AntigravityHandover};
#[cfg(any(test, feature = "test-support"))]
pub use lifecycle::initialize_antigravity_runtime;
pub use lifecycle::{
    abort_antigravity_turn, antigravity_run_exited_while_idle,
    antigravity_schedule_handover_disabled, clear_antigravity_schedule_handover_flag,
    clear_handed_over_timers, disable_antigravity_schedule_handover, drain_antigravity_events,
    enable_antigravity_schedule_handover, initialize_antigravity_runtime_with_credentials,
    run_antigravity_utility_prompt, submit_antigravity_prompt, take_handed_over_timers,
};
pub use state::{
    AntigravityHandedOverTimer, AntigravityRunSelection, AntigravityRuntimeBinding,
    AntigravityRuntimeState, AntigravityScheduleSpec,
};
#[cfg(any(test, feature = "test-support"))]
pub use steer_hooks::AFTER_STEER_PUBLISH_BEFORE_FENCE;
pub use steer_hooks::{
    attach_antigravity_steer_hooks, cleanup_antigravity_steer_hook_dir,
    note_antigravity_yield_requested, read_claimed_steer_prompt_ids, remove_claimed_steer_receipts,
    steer_hook_dir_for_run, strip_antigravity_steer_hook_args, ANTIGRAVITY_STEER_HOOK_DIR_ENV,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use crate::prompt_assembly::PromptEnvelope;
    use crate::provider::{
        AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
        ProviderLaunchResult, ProviderResumeState, RuntimeProviderRun,
    };
    use crate::terminal::TerminalOutputKind;

    use super::{
        abort_antigravity_turn, drain_antigravity_events, initialize_antigravity_runtime,
        submit_antigravity_prompt,
    };

    fn write_mock_acp_script(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-{name}-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let script = r#"#!/usr/bin/env python3
import json, sys

session_id = "ag-mock-session-1"
current_model = "gemini-4-neon"
current_thought = "high"
current_mode = "default"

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
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Mock Antigravity ACP", "version": "1.5.20"},
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True, "embeddedContext": True},
                    "_meta": {"antigravity": {"systemPrompt": {"append": True}}}
                }
            }
        })
    elif method in ("session/new", "session/resume"):
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "models": {
                    "currentModelId": f"{current_model}-{current_thought}",
                    "availableModels": [
                        {"modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)"},
                        {"modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)"},
                        {"modelId": "gemini-3.8-flash-low", "name": "Gemini 3.8 Flash (Low)"}
                    ]
                },
                "configOptions": [
                    {
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": current_model,
                        "options": [
                            {"value": "gemini-4-neon", "name": "Gemini 4 Neon"},
                            {"value": "gemini-3.8-flash", "name": "Gemini 3.8 Flash"}
                        ]
                    },
                    {
                        "id": "thought_level",
                        "category": "thought_level",
                        "type": "select",
                        "currentValue": current_thought,
                        "options": [
                            {"value": "low", "name": "Low"},
                            {"value": "high", "name": "High"}
                        ]
                    },
                    {
                        "id": "mode",
                        "category": "mode",
                        "type": "select",
                        "currentValue": current_mode,
                        "options": [
                            {"value": "default", "name": "Default"},
                            {"value": "plan", "name": "Plan"}
                        ]
                    }
                ]
            }
        })
    elif method == "session/set_config_option":
        cid = params.get("configId")
        val = params.get("value")
        if cid == "model" and val:
            current_model = val
        elif cid == "thought_level" and val:
            current_thought = val
        elif cid == "mode" and val:
            current_mode = val
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "configOptions": [
                    {"id": "model", "category": "model", "type": "select", "currentValue": current_model, "options": []},
                    {"id": "thought_level", "category": "thought_level", "type": "select", "currentValue": current_thought, "options": []},
                    {"id": "mode", "category": "mode", "type": "select", "currentValue": current_mode, "options": []}
                ]
            }
        })
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        if "ASK_QUESTION" in text:
            send({"jsonrpc": "2.0", "id": 900, "method": "session/request_permission", "params": {"sessionId": session_id, "toolCall": {"toolCallId": "interaction_q1", "title": "Pick deployment target"}, "options": [{"optionId": "opt-staging", "name": "Staging"}, {"optionId": "other", "name": "Other region"}]}})
            while True:
                answer = json.loads(sys.stdin.readline())
                if answer.get("id") == 900 and "method" not in answer:
                    break
            open(sys.argv[0] + ".trace", "a").write(json.dumps({"permission_answer": answer}) + "\n")
        elif "eu-west-1" in text:
            open(sys.argv[0] + ".trace", "a").write(json.dumps({"continuation": text}) + "\n")
        banner = None
        bare_banner = None
        if "VERIFY_BANNER" in text:
            banner = "Verification Required\nPlease verify your account in your browser to continue: https://accounts.example.test/verify"
        elif "BARE_QUOTA_BANNER" in text:
            bare_banner = "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 99h48m43s."
        elif "CAPACITY_BANNER" in text:
            bare_banner = "\n⚠️ You have exhausted your capacity on this model. Your quota will reset after 4h32m.\n"
        elif "QUOTA_BANNER" in text:
            banner = "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 102h46m8s."
        if bare_banner is not None:
            chunks = [bare_banner]
            if "QUOTED" in text:
                chunks.append("That line was only quoted.")
            for chunk in chunks:
                send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": chunk}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            continue
        if banner is not None:
            # agy acp 1.5.x: a backend error becomes one "\n⚠ %s\n" text chunk and a plain end_turn.
            chunks = ["Working on it.", "\n⚠ " + banner + "\n"]
            if "QUOTED" in text:
                chunks.append("That line was only quoted.")
            for chunk in chunks:
                send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": chunk}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
            continue
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": "thinking..."}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_1",
                    "name": "run_command",
                    "args": {"CommandLine": "echo hi"},
                    "status": "completed",
                    "kind": "execute",
                    "title": "echo hi"
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": f"ECHO[{current_model}/{current_thought}/{current_mode}]: {text}"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 100,
                    "outputTokens": 25,
                    "cachedReadTokens": 10,
                    "thoughtTokens": 5,
                    "totalTokens": 125
                }
            }
        })
    elif method == "session/cancel":
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {}})
"#;
        fs::write(&path, script).expect("mock acp script should write");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .expect("mock acp script should be executable");
        path
    }

    fn mock_run(
        script: &std::path::Path,
        model: &str,
        variant: Option<&str>,
    ) -> RuntimeProviderRun {
        let mut request =
            LaunchProviderRequest::new("session-1", "antigravity", "antigravity", "default", model)
                .with_working_directory(std::env::temp_dir())
                .with_execution_mode(AgentExecutionMode::Build)
                .with_permission_level(AgentPermissionLevel::Yolo);
        if let Some(variant) = variant {
            request = request.with_variant(Some(variant.to_string()));
        }
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        RuntimeProviderRun::new("run-ag-1", &request, launch)
    }

    #[test]
    fn antigravity_runtime_streams_reasoning_tools_output_usage_and_switches_model() {
        let script = write_mock_acp_script("stream");
        let run = mock_run(&script, "gemini-3.8-flash", Some("low"));
        let mut binding =
            initialize_antigravity_runtime(&run).expect("mock antigravity runtime should init");

        let envelope = PromptEnvelope::new(
            "hello antigravity",
            "be concise",
            Vec::new(),
            Default::default(),
        );
        submit_antigravity_prompt(&run, &mut binding.state, &envelope)
            .expect("prompt submit should succeed");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        let mut reasoning = String::new();
        let mut saw_tool = false;
        let mut completed = false;
        let mut total_tokens = None;
        let mut resume_state: Option<ProviderResumeState> = None;

        while Instant::now() < deadline && !completed {
            let batch = drain_antigravity_events(&run, &mut binding.state, None)
                .expect("drain should succeed");
            for chunk in batch.chunks {
                match chunk.kind {
                    TerminalOutputKind::ProviderOutput => {
                        output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                    }
                    TerminalOutputKind::ProviderReasoning => {
                        reasoning.push_str(&String::from_utf8_lossy(&chunk.bytes));
                    }
                    TerminalOutputKind::ProviderTool => {
                        saw_tool = true;
                    }
                    _ => {}
                }
            }
            if let Some(usage) = batch.resolved_usage {
                total_tokens = usage.total_tokens;
            }
            if batch.resolved_resume_state.is_some() {
                resume_state = batch.resolved_resume_state;
            }
            if batch.prompt_completed {
                completed = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        abort_antigravity_turn(&run, &mut binding.state).expect("abort should succeed");
        drop(binding);
        let _ = fs::remove_file(&script);

        assert!(completed, "turn should complete");
        assert_eq!(reasoning, "thinking...");
        assert!(saw_tool, "tool call chunk should be emitted");
        assert!(
            output.contains("ECHO[gemini-3.8-flash/low/default]: hello antigravity"),
            "unexpected output: {output}"
        );
        assert_eq!(total_tokens, Some(125));
        assert_eq!(
            resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-mock-session-1")
        );
    }

    /// Submits `prompt` and drains until the turn ends: its output and terminal failure.
    fn run_turn(
        run: &RuntimeProviderRun,
        state: &mut super::AntigravityRuntimeState,
        prompt: &str,
    ) -> (String, Option<String>) {
        let envelope = PromptEnvelope::new(prompt, "", Vec::new(), Default::default());
        submit_antigravity_prompt(run, state, &envelope).expect("prompt submit should succeed");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        while Instant::now() < deadline {
            let batch = drain_antigravity_events(run, state, None).expect("drain should succeed");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            if batch.prompt_completed {
                return (output, batch.terminal_failure);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("turn for {prompt:?} did not end: {output}");
    }

    /// A Stop can meet a turn that a hot reload handed over and that no prompt has continued yet.
    #[test]
    fn the_prompt_after_a_stop_does_not_continue_a_handed_over_turn() {
        let script = write_mock_acp_script("stopped-after-swap");
        let run = mock_run(&script, "gemini-3.8-flash", Some("low"));
        let mut binding =
            initialize_antigravity_runtime(&run).expect("mock antigravity runtime should init");
        let first = PromptEnvelope::new("first", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &first).expect("submit");
        binding.state.adopted_turn = true;

        abort_antigravity_turn(&run, &mut binding.state).expect("abort");
        let (output, _) = run_turn(&run, &mut binding.state, "second");
        drop(binding);
        let _ = fs::remove_file(&script);

        assert!(output.contains("second"), "unexpected output: {output}");
    }

    #[test]
    fn an_agy_error_banner_fails_the_turn_instead_of_completing_it() {
        use crate::provider::{TurnOutcome, TurnOutcomeKind};
        let script = write_mock_acp_script("error-banner");
        let run = mock_run(&script, "gemini-4-neon", Some("high"));
        let mut binding =
            initialize_antigravity_runtime(&run).expect("mock antigravity runtime should init");

        let (output, verification) = run_turn(&run, &mut binding.state, "VERIFY_BANNER");
        let (_, quota) = run_turn(&run, &mut binding.state, "QUOTA_BANNER");
        let (_, quoted) = run_turn(&run, &mut binding.state, "VERIFY_BANNER QUOTED");
        let (_, next) = run_turn(&run, &mut binding.state, "hello again");
        drop(binding);
        let _ = fs::remove_file(&script);

        assert!(output.contains("⚠ Verification Required"), "{output}");
        let verification = verification.expect("a verification check must fail the turn");
        assert_eq!(
            verification,
            "Verification Required Please verify your account in your browser to continue: https://accounts.example.test/verify"
        );
        let outcome = TurnOutcome::classify("antigravity", &verification);
        assert_eq!(outcome.kind, TurnOutcomeKind::SignInRequired);
        assert!(!outcome.retryable);
        assert!(
            outcome
                .notice()
                .contains("account verification in your browser"),
            "{}",
            outcome.notice()
        );

        let quota = quota.expect("a used-up quota must fail the turn");
        assert_eq!(
            TurnOutcome::classify("antigravity", &quota).kind,
            TurnOutcomeKind::UsageLimit
        );
        assert_eq!(quoted, None, "a banner followed by more output is prose");
        assert_eq!(next, None, "the next turn on the same session completes");
    }

    #[test]
    fn row1222_antigravity_quota_banners_fail_with_explicit_error_and_reset_time() {
        use crate::provider::{usage_limit_reset_at_ms, TurnOutcome, TurnOutcomeKind};
        let script = write_mock_acp_script("row1222-quota-banners");
        let run = mock_run(&script, "gemini-4-neon", Some("high"));
        let mut binding =
            initialize_antigravity_runtime(&run).expect("mock antigravity runtime should init");

        let run_with_explicit = |run: &RuntimeProviderRun,
                                 state: &mut super::AntigravityRuntimeState,
                                 prompt: &str|
         -> (Option<String>, bool) {
            let envelope = PromptEnvelope::new(prompt, "", Vec::new(), Default::default());
            submit_antigravity_prompt(run, state, &envelope).expect("prompt submit should succeed");
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let batch = drain_antigravity_events(run, state, None).expect("drain");
                if batch.prompt_completed {
                    return (batch.terminal_failure, batch.explicit_provider_error);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("turn for {prompt:?} did not end");
        };

        let (bare, bare_explicit) =
            run_with_explicit(&run, &mut binding.state, "BARE_QUOTA_BANNER");
        let (capacity, capacity_explicit) =
            run_with_explicit(&run, &mut binding.state, "CAPACITY_BANNER");
        let (quoted, quoted_explicit) =
            run_with_explicit(&run, &mut binding.state, "BARE_QUOTA_BANNER QUOTED");
        drop(binding);
        let _ = fs::remove_file(&script);

        let now = 1_797_642_000_000u64;
        let bare = bare.expect("bare quota banner must fail the turn");
        assert!(
            bare_explicit,
            "quota banner must set explicit_provider_error"
        );
        assert_eq!(
            TurnOutcome::classify("antigravity", &bare).kind,
            TurnOutcomeKind::UsageLimit
        );
        assert_eq!(
            usage_limit_reset_at_ms(&bare, now),
            Some(now + ((99 * 60 + 48) * 60 + 43) * 1_000)
        );

        let capacity = capacity.expect("capacity banner must fail the turn");
        assert!(
            capacity_explicit,
            "capacity banner must set explicit_provider_error"
        );
        assert_eq!(
            TurnOutcome::classify("antigravity", &capacity).kind,
            TurnOutcomeKind::UsageLimit
        );
        assert_eq!(
            usage_limit_reset_at_ms(&capacity, now),
            Some(now + (4 * 60 + 32) * 60_000)
        );

        assert_eq!(
            quoted, None,
            "a bare banner followed by prose must complete"
        );
        assert!(!quoted_explicit);
    }

    #[test]
    fn row1222_quota_banner_followed_by_idle_stop_hook_fails_as_usage_limit_not_success() {
        use crate::provider::{usage_limit_reset_at_ms, TurnOutcome, TurnOutcomeKind};
        use std::io::Write;
        use std::process::{Command, Stdio};
        let temp_dir = crate::test_support::TestTempDir::new("row1222-idle-stop");
        let script = temp_dir.path().join("mock-antigravity-r1222-idle.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1222-idle-sess-1"
current_model = "gemini-4-neon"
current_mode = "default"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "model", "currentValue": current_model}, {"id": "mode", "currentValue": current_mode}]}})
    elif method == "session/set_config_option":
        if params.get("configId") == "model" and params.get("value"):
            current_model = params["value"]
        elif params.get("configId") == "mode" and params.get("value"):
            current_mode = params["value"]
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": "model", "currentValue": current_model}, {"id": "mode", "currentValue": current_mode}]}})
    elif method == "session/prompt":
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 99h48m43s.\n",
                    },
                },
            },
        })
        time.sleep(30)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r1222-idle",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:test-r1222-idle".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r1222-idle", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let prompt = PromptEnvelope::new("QUOTA_IDLE_STOP", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &prompt).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_banner = false;
        while Instant::now() < deadline && !saw_banner {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch
                .chunks
                .iter()
                .any(|c| String::from_utf8_lossy(&c.bytes).contains("Individual quota reached"))
            {
                saw_banner = true;
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_banner, "must observe quota banner before final Stop");

        let mut child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn steer hook");
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"continuationActive":false}"#,
            )
            .unwrap();
        let out = child.wait_with_output().expect("hook output");
        assert!(out.status.success(), "hook failed: {:?}", out.stderr);

        let fence = hook_root.join("stop-allowed");
        let status = Command::new("python3")
            .arg("-c")
            .arg("import os, sys, time; p=sys.argv[1]; t=time.time()-6.0; os.utime(p, (t, t))")
            .arg(&fence)
            .status()
            .expect("backdate fence mtime");
        assert!(status.success());

        let settled = drain_antigravity_events(&run, &mut binding.state, None).expect("settle");
        drop(binding);
        let _ = fs::remove_file(&script);
        let _ = fs::remove_dir_all(&hook_root);

        assert!(
            settled.prompt_completed,
            "idle stopped quota turn must settle"
        );
        assert!(
            settled.explicit_provider_error,
            "idle stopped quota turn must mark explicit_provider_error"
        );
        let failure = settled
            .terminal_failure
            .expect("idle stopped quota banner must fail instead of settling as success");
        assert_eq!(
            TurnOutcome::classify("antigravity", &failure).kind,
            TurnOutcomeKind::UsageLimit
        );
        let now = 1_797_642_000_000u64;
        assert_eq!(
            usage_limit_reset_at_ms(&failure, now),
            Some(now + ((99 * 60 + 48) * 60 + 43) * 1_000)
        );
    }

    #[test]
    fn a_typed_question_answer_that_matches_no_option_reaches_the_agent() {
        use crate::provider::{
            ProviderNativeInteractionBridge, ProviderNativeInteractionResolution,
        };
        use crate::session::RuntimeInteraction;
        use std::sync::Arc;

        struct TypedAnswer;
        impl ProviderNativeInteractionBridge for TypedAnswer {
            fn request_blocking(
                &self,
                _session_id: &str,
                _interaction: RuntimeInteraction,
            ) -> Result<ProviderNativeInteractionResolution, crate::error::DaemonError>
            {
                Ok(ProviderNativeInteractionResolution {
                    status: "answered".to_string(),
                    choice_id: Some("other".to_string()),
                    reply: Some("eu-west-1".to_string()),
                    withdrawn: false,
                    files: Vec::new(),
                    site_login: false,
                })
            }
        }

        let script = write_mock_acp_script("typed_answer");
        let trace = PathBuf::from(format!("{}.trace", script.display()));
        let request = LaunchProviderRequest::new(
            "session-q",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_agent_id("agent-q")
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: vec!["acp".to_string()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_root = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("steer hooks should attach")
            .expect("managed Antigravity launch should get steer hooks");
        hook_root.persist_for_launch();
        let run = RuntimeProviderRun::new("run-ag-typed", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init should succeed");
        let bridge: Arc<dyn ProviderNativeInteractionBridge> = Arc::new(TypedAnswer);

        let prompt = PromptEnvelope::new("ASK_QUESTION now", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &prompt).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut continued = false;
        while Instant::now() < deadline && !continued {
            drain_antigravity_events(&run, &mut binding.state, Some(&bridge)).expect("drain");
            continued = fs::read_to_string(&trace)
                .map(|t| t.contains("continuation"))
                .unwrap_or(false);
            std::thread::sleep(Duration::from_millis(20));
        }
        abort_antigravity_turn(&run, &mut binding.state).expect("abort");
        drop(binding);
        let recorded = fs::read_to_string(&trace).unwrap_or_default();
        let _ = fs::remove_file(&script);
        let _ = fs::remove_file(&trace);
        drop(hook_root);

        // ACP can only carry an option back, so the provider hears Cancel for the question
        // itself; the person's typed answer must still reach the agent in the same turn.
        assert!(
            recorded.contains(r#""outcome": "cancelled""#),
            "the question itself is answered as cancelled: {recorded}"
        );
        assert!(
            continued
                && recorded.contains("eu-west-1")
                && recorded.contains("Pick deployment target"),
            "the typed answer must reach the agent with its question: {recorded}"
        );
    }

    #[test]
    fn antigravity_runtime_rejects_steering_and_maps_permissions_with_utf8_safety() {
        use crate::provider::{
            ProviderNativeInteractionBridge, ProviderNativeInteractionResolution,
        };
        use crate::session::{RuntimeInteraction, RuntimeInteractionKind};
        use std::sync::{Arc, Mutex};

        struct RecordingBridge {
            seen: Mutex<Vec<RuntimeInteraction>>,
            reply_choice: &'static str,
        }

        impl ProviderNativeInteractionBridge for RecordingBridge {
            fn request_blocking(
                &self,
                _session_id: &str,
                interaction: RuntimeInteraction,
            ) -> Result<ProviderNativeInteractionResolution, crate::error::DaemonError>
            {
                self.seen.lock().unwrap().push(interaction);
                Ok(ProviderNativeInteractionResolution {
                    status: "answered".to_string(),
                    choice_id: Some(self.reply_choice.to_string()),
                    reply: None,
                    withdrawn: false,
                    files: Vec::new(),
                    site_login: false,
                })
            }
        }

        // 1. Verify card registry UTF-8 boundary truncation & non-sudo question prefix.
        let unicode_args = format!("{{\"cmd\":\"{}\"}}", "é".repeat(400));
        let perm_card = crate::boundary_helpers::antigravity_native_permission_card(
            "agent-1",
            None,
            "run_command",
            &unicode_args,
            Vec::new(),
            None,
        );
        assert!(perm_card.id().starts_with("antigravity-permission-"));
        assert_eq!(perm_card.kind(), RuntimeInteractionKind::Permission);
        assert!(perm_card
            .message()
            .contains("Antigravity wants to run `run_command`:"));

        let question_card = crate::boundary_helpers::antigravity_native_question_card(
            "agent-1",
            Some("Which branch?"),
            Vec::new(),
            None,
        );
        assert!(question_card.id().starts_with("antigravity-question-"));
        assert_eq!(question_card.kind(), RuntimeInteractionKind::Choice);

        // 2. Verify opaque ACP optionId maps to shared `allow_once` choice and translates back,
        // and steering fails with steer_not_submitted without overwriting active_prompt_request_id.
        let script = write_mock_acp_script("perm_steer");
        let mut request = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_agent_id("agent-1")
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Required);
        request = request.with_variant(Some("high".to_string()));
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let run = RuntimeProviderRun::new("run-ag-2", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init should succeed");

        binding.state.active_prompt_request_id = Some(42);
        let mut steer_envelope =
            PromptEnvelope::new("steer now", "", Vec::new(), Default::default());
        steer_envelope.steering = true;
        let err = submit_antigravity_prompt(&run, &mut binding.state, &steer_envelope)
            .expect_err("steering should be refused");
        assert!(matches!(
            err,
            crate::error::DaemonError::ProviderPromptSteerRejected { .. }
        ));
        assert_eq!(binding.state.active_prompt_request_id, Some(42));
        binding.state.active_prompt_request_id = None;

        let recorder = Arc::new(RecordingBridge {
            seen: Mutex::new(Vec::new()),
            reply_choice: "allow_once",
        });
        let bridge: Arc<dyn ProviderNativeInteractionBridge> = recorder.clone();
        let perm_msg = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {
                "toolCall": {
                    "toolCallId": "call_opaque_1",
                    "name": "run_command",
                    "rawInput": { "cmd": "é".repeat(400) }
                },
                "options": [
                    { "optionId": "opaque-acp-allow-id", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "opaque-acp-deny-id", "name": "Deny", "kind": "reject_once" }
                ]
            }
        });
        let mut batch = crate::provider::ProviderPromptSignalBatch::default();
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            perm_msg,
            Some(&bridge),
            &mut batch,
        )
        .expect("permission bridge should handle opaque optionId and multibyte UTF-8");
        let seen = recorder.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].choices()[0].id(), "allow_once");
        assert_eq!(seen[0].choices()[1].id(), "deny");
        drop(seen);

        drop(binding);
        let _ = fs::remove_file(&script);
    }

    #[test]
    fn antigravity_runtime_surfaces_resume_failure_and_unconfirmed_plan_mode() {
        let path = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-errors-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let script = r#"#!/usr/bin/env python3
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    msg = json.loads(line)
    req_id, method = msg.get("id"), msg.get("method")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":req_id,"result":{"protocolVersion":1,"agentCapabilities":{}}})
    elif method == "session/resume":
        send({"jsonrpc":"2.0","id":req_id,"error":{"code":-32002,"message":"session not found"}})
    elif method == "session/new":
        send({"jsonrpc":"2.0","id":req_id,"result":{"sessionId":"ag-new-1","configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[]},{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[]}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc":"2.0","id":req_id,"error":{"code":-32602,"message":"plan mode rejected"}})
"#;
        fs::write(&path, script).expect("write error mock");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod error mock");

        let resume_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_resume_state(ProviderResumeState::from_antigravity_session_id(
            "ag-missing-1",
        ));
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(path.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let resume_run = RuntimeProviderRun::new("run-ag-resume", &resume_req, launch.clone());
        let mut binding = initialize_antigravity_runtime(&resume_run).expect("init");
        let env = PromptEnvelope::new("hi", "", Vec::new(), Default::default());
        let resume_err = submit_antigravity_prompt(&resume_run, &mut binding.state, &env)
            .expect_err("missing session resume must not fall through to session/new");
        assert!(
            matches!(
                resume_err,
                crate::error::DaemonError::ProviderProtocol {
                    operation: "antigravity_session_not_found",
                    ..
                }
            ),
            "expected antigravity_session_not_found, got {resume_err:?}"
        );
        assert!(binding.state.session_id().is_none());
        drop(binding);

        let plan_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Plan);
        let plan_run = RuntimeProviderRun::new("run-ag-plan", &plan_req, launch);
        let mut binding = initialize_antigravity_runtime(&plan_run).expect("init");
        let plan_err = submit_antigravity_prompt(&plan_run, &mut binding.state, &env)
            .expect_err("rejected plan mode must fail prompt submission");
        assert!(plan_err.to_string().contains("plan mode rejected"));
        assert_ne!(binding.state.active_mode.as_deref(), Some("plan"));
        drop(binding);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn antigravity_runtime_rejects_omitted_mode_and_effort_confirmations_and_preserves_pending_resume(
    ) {
        let path = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-confirm-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let marker = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-confirm-count-{}-{:08x}.txt",
            std::process::id(),
            rand::random::<u32>()
        ));
        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
marker = {marker:?}
count = 0
if os.path.exists(marker):
    count = int(open(marker).read().strip() or "0")
count += 1
open(marker, "w").write(str(count))
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    msg = json.loads(line)
    req_id, method = msg.get("id"), msg.get("method")
    if method == "initialize":
        if os.environ.get("FAIL_INIT_ON_COUNT") == str(count):
            send({{"jsonrpc":"2.0","id":req_id,"error":{{"code":-32000,"message":"transient init failure"}}}})
            sys.exit(1)
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"protocolVersion":1,"agentCapabilities":{{}}}}}})
    elif method == "session/new":
        # Confirm model only (or model + mode / effort) so setters are exercised deterministically.
        opts = [{{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[]}}]
        if os.environ.get("CONFIRM_DEFAULT_MODE") == "1":
            opts.append({{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[]}})
        if os.environ.get("CONFIRM_HIGH_EFFORT") == "1":
            opts.append({{"id":"thought_level","category":"thought_level","type":"select","currentValue":"high","options":[]}})
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"sessionId":"ag-confirm-1","configOptions":opts}}}})
    elif method == "session/resume":
        sid = msg["params"]["sessionId"]
        opts = [{{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[]}}]
        if os.environ.get("OMIT_MODE_ON_RESUME") != "1":
            opts.append({{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[]}})
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"sessionId":sid,"configOptions":opts}}}})
    elif method == "session/set_config_option":
        if os.environ.get("MODE_DOWNGRADES_EFFORT") == "1" and msg["params"].get("configId") == "mode":
            # Confirm Plan mode while silently downgrading earlier thought_level from high to low.
            send({{"jsonrpc":"2.0","id":req_id,"result":{{"configOptions":[
                {{"id":"model","category":"model","type":"select","currentValue":"gemini-4-neon","options":[]}},
                {{"id":"thought_level","category":"thought_level","type":"select","currentValue":"low","options":[]}},
                {{"id":"mode","category":"mode","type":"select","currentValue":msg["params"]["value"],"options":[]}}
            ]}}}})
        else:
            # Return success with empty configOptions (omitting confirmation).
            send({{"jsonrpc":"2.0","id":req_id,"result":{{"configOptions":[]}}}})
    elif method == "session/prompt":
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"stopReason":"end_turn"}}}})
"#,
            marker = marker.display().to_string(),
        );
        fs::write(&path, script).expect("write confirm mock");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod confirm mock");

        let make_launch = |extra_env: &[(&str, &str)]| {
            let mut env = BTreeMap::new();
            for (k, v) in extra_env {
                env.insert((*k).to_string(), (*v).to_string());
            }
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some(path.display().to_string()),
                pty_args: Vec::new(),
                pty_env: env,
                pty_env_remove: Vec::new(),
                working_directory: Some(std::env::temp_dir()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            }
        };
        let env = PromptEnvelope::new("hi", "", Vec::new(), Default::default());

        // 1. Initial setup: missing mode confirmation must fail Plan submission.
        let plan_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Plan);
        let plan_run = RuntimeProviderRun::new("run-ag-omit-plan", &plan_req, make_launch(&[]));
        let mut binding = initialize_antigravity_runtime(&plan_run).expect("init plan");
        assert!(binding.state.active_model.is_none());
        assert!(binding.state.active_variant.is_none());
        assert!(binding.state.active_mode.is_none());
        let err = submit_antigravity_prompt(&plan_run, &mut binding.state, &env)
            .expect_err("omitted mode confirmation must fail prompt submission");
        assert!(err
            .to_string()
            .contains("omitted confirmation for requested mode"));
        assert!(binding.state.active_mode.is_none());
        drop(binding);

        // 2. Initial setup: missing thought_level confirmation must fail (not be skipped by init seeding).
        let effort_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_variant(Some("high".to_string()))
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build);
        let effort_run = RuntimeProviderRun::new(
            "run-ag-omit-effort",
            &effort_req,
            make_launch(&[("CONFIRM_DEFAULT_MODE", "1")]),
        );
        let mut binding = initialize_antigravity_runtime(&effort_run).expect("init effort");
        assert_eq!(binding.selection.variant.as_deref(), Some("high"));
        assert!(
            binding.state.active_variant.is_none(),
            "requested effort must not be treated as provider-confirmed before ACP confirms it"
        );
        let err = submit_antigravity_prompt(&effort_run, &mut binding.state, &env)
            .expect_err("omitted effort confirmation must fail prompt submission");
        assert!(err
            .to_string()
            .contains("omitted confirmation for requested reasoning effort"));
        assert!(binding.state.active_variant.is_none());
        drop(binding);

        // 2b. Final confirmation check: setting Plan mode must fail if response downgrades earlier effort.
        let plan_high_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_variant(Some("high".to_string()))
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Plan);
        let plan_high_run = RuntimeProviderRun::new(
            "run-ag-mode-downgrades-effort",
            &plan_high_req,
            make_launch(&[
                ("CONFIRM_HIGH_EFFORT", "1"),
                ("MODE_DOWNGRADES_EFFORT", "1"),
            ]),
        );
        let mut binding = initialize_antigravity_runtime(&plan_high_run).expect("init plan+high");
        let err = submit_antigravity_prompt(&plan_high_run, &mut binding.state, &env)
            .expect_err("mode setter downgrading earlier effort confirmation must fail submission");
        assert!(err
            .to_string()
            .contains("final session state did not retain requested reasoning effort"));
        assert_eq!(binding.state.active_variant.as_deref(), Some("low"));
        assert!(binding.state.active_prompt_request_id.is_none());
        drop(binding);

        // 3. Resumed setup after restart: old child's confirmed Plan mode must be cleared on restart.
        let resumed_plan_run = RuntimeProviderRun::new(
            "run-ag-resume-omit-plan",
            &plan_req,
            make_launch(&[("OMIT_MODE_ON_RESUME", "1")]),
        );
        let mut binding = initialize_antigravity_runtime(&resumed_plan_run).expect("init plan #1");
        binding.state.session_id = Some("ag-plan-keep".to_string());
        binding.state.active_mode = Some("plan".to_string());
        binding.state.active_model = Some("gemini-4-neon".to_string());
        let _ = binding.state.child.kill();
        let _ = binding.state.child.wait();
        let err = submit_antigravity_prompt(&resumed_plan_run, &mut binding.state, &env)
            .expect_err("resumed replacement omitting Plan mode must not inherit old child mode");
        assert!(err
            .to_string()
            .contains("omitted confirmation for requested mode"));
        assert!(binding.state.active_mode.is_none());
        drop(binding);

        // 4. Failed spawn followed by failed initialize followed by successful retry must preserve resume ID.
        let _ = fs::remove_file(&marker);
        let resume_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build);
        let resume_run = RuntimeProviderRun::new(
            "run-ag-double-restart",
            &resume_req,
            make_launch(&[("FAIL_INIT_ON_COUNT", "2")]),
        );
        let mut binding = initialize_antigravity_runtime(&resume_run).expect("init #1");
        binding.state.session_id = Some("ag-keep-me".to_string());
        binding.state.active_mode = Some("default".to_string());
        let _ = binding.state.child.kill();
        let _ = binding.state.child.wait();

        // 4a. Transient spawn failure must save pending_resume_session_id before returning Err.
        let real_program = binding.state.program.clone();
        binding.state.program = "/nonexistent/chariox-missing-antigravity-bin".to_string();
        let spawn_err = submit_antigravity_prompt(&resume_run, &mut binding.state, &env)
            .expect_err("missing binary should fail spawn");
        assert!(
            matches!(
                spawn_err,
                crate::error::DaemonError::LocalTransport {
                    operation: "restart_antigravity_child",
                    ..
                }
            ),
            "expected LocalTransport restart_antigravity_child, got {spawn_err:?}"
        );
        assert!(spawn_err
            .to_string()
            .contains("failed to start Antigravity ACP"));
        assert!(binding.state.session_id.is_none());
        assert!(binding.state.active_mode.is_none());
        assert_eq!(
            binding.state.pending_resume_session_id.as_deref(),
            Some("ag-keep-me")
        );

        // 4b. Restore program; replacement #2 fails initialize and must still preserve resume ID.
        binding.state.program = real_program;
        let restart_err = submit_antigravity_prompt(&resume_run, &mut binding.state, &env)
            .expect_err("second child init should fail");
        assert!(restart_err.to_string().contains("transient init failure"));
        let _ = binding.state.child.wait();
        assert!(binding.state.session_id.is_none());
        assert_eq!(
            binding.state.pending_resume_session_id.as_deref(),
            Some("ag-keep-me")
        );

        // 4c. Replacement #3 succeeds and resumes "ag-keep-me" rather than calling session/new.
        submit_antigravity_prompt(&resume_run, &mut binding.state, &env)
            .expect("third child should resume preserved session id");
        assert_eq!(binding.state.session_id(), Some("ag-keep-me"));
        assert!(binding.state.pending_resume_session_id.is_none());
        drop(binding);

        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&marker);
    }

    #[test]
    fn stale_antigravity_run_with_exited_child_never_restarts_frozen_child() {
        let script = write_mock_acp_script("stale_no_restart");
        let count_file = std::env::temp_dir().join(format!(
            "chariox-ag-stale-count-{}-{}.txt",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let wrapper = std::env::temp_dir().join(format!(
            "chariox-ag-stale-wrapper-{}-{}.sh",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let wrapper_body = format!(
            "#!/bin/sh\necho spawn >> \"{}\"\nexec \"{}\" \"$@\"\n",
            count_file.display(),
            script.display()
        );
        fs::write(&wrapper, wrapper_body).expect("write wrapper");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))
                .expect("chmod wrapper");
        }
        let req = LaunchProviderRequest::new(
            "session-stale",
            "antigravity",
            "antigravity",
            "old-account",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build);
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(wrapper.display().to_string()),
            pty_args: vec!["acp".to_string()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut stale_run = RuntimeProviderRun::new("run-ag-stale-dead", &req, launch);
        let mut binding = initialize_antigravity_runtime(&stale_run).expect("init #1");
        let spawns_before = fs::read_to_string(&count_file)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(spawns_before, 1);

        // Simulate settings change marking the run stale while its idle child exits.
        stale_run.mark_settings_stale();
        let _ = binding.state.child.kill();
        let _ = binding.state.child.wait();

        let env = PromptEnvelope::new("hello", "", Vec::new(), Default::default());
        let err = submit_antigravity_prompt(&stale_run, &mut binding.state, &env)
            .expect_err("stale run with exited child must not respawn frozen old child");
        assert!(
            err.to_string().contains("stale"),
            "expected stale-run error, got: {err}"
        );
        let spawns_after = fs::read_to_string(&count_file)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            spawns_after, 1,
            "stale run must never spawn a second child with frozen old args/env"
        );

        drop(binding);
        let _ = fs::remove_file(&wrapper);
        let _ = fs::remove_file(&count_file);
        let _ = fs::remove_file(&script);
    }

    #[test]
    fn antigravity_mid_turn_steering_delivers_ordered_steers_via_hooks_without_cancel() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let script = write_mock_acp_script("steer_hooks");
        let request = LaunchProviderRequest::new(
            "session-steer",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_agent_id("agent-steer")
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);

        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: vec!["acp".to_string()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_root_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("steer hooks should attach")
            .expect("managed Antigravity launch should get steer hooks");
        let hook_root = hook_root_guard.path().to_path_buf();
        let hook_agents_dir = hook_root.join(".agents");
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair[0] == "--add-dir" && pair[1] == hook_root.display().to_string()));
        assert_eq!(
            launch
                .pty_env
                .get(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
                .map(String::as_str),
            Some(hook_root.to_string_lossy().as_ref())
        );
        hook_root_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-ag-steer", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init should succeed");
        assert_eq!(
            binding
                .state
                .steer_channel
                .as_ref()
                .map(|channel| channel.root()),
            Some(hook_root.as_path())
        );

        let invoke_hook = |payload: serde_json::Value| -> serde_json::Value {
            let mut child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(&hook_agents_dir)
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("node steer hook should spawn");
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(payload.to_string().as_bytes())
                .unwrap();
            let output = child.wait_with_output().expect("hook should finish");
            assert!(
                output.status.success(),
                "hook failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice(&output.stdout).expect("hook stdout should be valid JSON")
        };

        // 1. Idle agent rejects steering with steer_not_submitted.
        let mut idle_steer = PromptEnvelope::new("too early", "", Vec::new(), Default::default());
        idle_steer.steering = true;
        assert!(matches!(
            submit_antigravity_prompt(&run, &mut binding.state, &idle_steer),
            Err(crate::error::DaemonError::ProviderPromptSteerRejected { .. })
        ));

        // 2. Active turn accepts two steers in strict FIFO order without changing active_prompt_request_id.
        binding.state.active_prompt_request_id = Some(42);
        let mut steer_one = PromptEnvelope::new(
            "first steer",
            "BASE_CTX\nTURN_ORIGIN_CTX",
            vec![crate::session::PromptAttachment::new(
                "file:///tmp/note.txt",
                "text/plain",
                Some("note.txt".to_string()),
            )],
            Default::default(),
        );
        steer_one.hidden_base = "BASE_CTX".to_string();
        steer_one.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &steer_one)
            .expect("first mid-turn steer should be accepted");

        let mut steer_two = PromptEnvelope::new("second steer", "", Vec::new(), Default::default());
        steer_two.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &steer_two)
            .expect("second mid-turn steer should be accepted");
        assert_eq!(binding.state.active_prompt_request_id, Some(42));

        // 3. Binary image attachment steers are refused honestly instead of silently dropped.
        let mut image_steer = PromptEnvelope::new(
            "look at screenshot",
            "",
            vec![crate::session::PromptAttachment::new(
                "data:image/png;base64,AA==",
                "image/png",
                Some("shot.png".to_string()),
            )
            .with_contents_base64("AA==")],
            Default::default(),
        );
        image_steer.steering = true;
        assert!(matches!(
            submit_antigravity_prompt(&run, &mut binding.state, &image_steer),
            Err(crate::error::DaemonError::ProviderPromptSteerRejected { .. })
        ));

        // 4. PostInvocation drains both steers in order and forces loop continuation.
        let post_out = invoke_hook(serde_json::json!({
            "hookEventName": "PostInvocation",
            "invocationNum": 0
        }));
        assert_eq!(post_out["terminationBehavior"], "force_continue");
        let steps = post_out["injectSteps"]
            .as_array()
            .expect("PostInvocation should emit injectSteps");
        assert_eq!(steps.len(), 3);
        assert_eq!(
            steps[0]["systemMessage"]["systemMessage"],
            "TURN_ORIGIN_CTX"
        );
        assert!(steps[1]["userMessage"]
            .as_str()
            .unwrap()
            .contains("first steer"));
        assert!(steps[1]["userMessage"]
            .as_str()
            .unwrap()
            .contains("note.txt"));
        assert_eq!(steps[2]["userMessage"], "second steer");

        // 5. Subsequent PreInvocation sees empty queue (no duplicate injection).
        let pre_out = invoke_hook(serde_json::json!({
            "hookEventName": "PreInvocation",
            "invocationNum": 1
        }));
        assert_eq!(pre_out, serde_json::json!({}));

        // 6. Late steer arriving before Stop(NO_TOOL_CALL) continues the turn cleanly.
        let mut steer_three =
            PromptEnvelope::new("third steer at stop", "", Vec::new(), Default::default());
        steer_three.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &steer_three)
            .expect("late steer before Stop should be accepted");
        let stop_continue = invoke_hook(serde_json::json!({
            "hookEventName": "Stop",
            "terminationReason": "NO_TOOL_CALL"
        }));
        assert_eq!(stop_continue["decision"], "continue");
        assert_eq!(stop_continue["reason"], "third steer at stop");

        // 7. Empty Stop(NO_TOOL_CALL) publishes stop-allowed fence; subsequent steers fall back to queue.
        let stop_allow = invoke_hook(serde_json::json!({
            "hookEventName": "Stop",
            "terminationReason": "NO_TOOL_CALL"
        }));
        assert_eq!(stop_allow["decision"], "allow");
        let mut post_stop_steer =
            PromptEnvelope::new("too late after stop", "", Vec::new(), Default::default());
        post_stop_steer.steering = true;
        assert!(matches!(
            submit_antigravity_prompt(&run, &mut binding.state, &post_stop_steer),
            Err(crate::error::DaemonError::ProviderPromptSteerRejected { .. })
        ));

        // 8. Buffered terminal response for active_prompt_request_id also refuses steering.
        binding.state.steer_channel.as_mut().unwrap().begin_turn();
        binding
            .state
            .buffered_messages
            .push_back(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 42,
                "result": { "stopReason": "end_turn" }
            }));
        let mut settled_steer =
            PromptEnvelope::new("already settled", "", Vec::new(), Default::default());
        settled_steer.steering = true;
        assert!(matches!(
            submit_antigravity_prompt(&run, &mut binding.state, &settled_steer),
            Err(crate::error::DaemonError::ProviderPromptSteerRejected { .. })
        ));
        binding.state.buffered_messages.clear();

        // 9. Stop(USER_CANCELED) never revives a cancelled turn even if a steer is pending.
        let mut cancel_steer =
            PromptEnvelope::new("do not revive cancel", "", Vec::new(), Default::default());
        cancel_steer.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &cancel_steer)
            .expect("steer before cancel should enqueue");
        let stop_cancel = invoke_hook(serde_json::json!({
            "hookEventName": "Stop",
            "terminationReason": "USER_CANCELED"
        }));
        assert_eq!(stop_cancel["decision"], "allow");

        // 10. Dropping AntigravityRuntimeState cleans up the private hook directory completely.
        binding.state.active_prompt_request_id = None;
        drop(binding);
        let _ = fs::remove_file(&script);
        assert!(
            !hook_root.exists(),
            "dropping AntigravityRuntimeState must delete its steer hook directory"
        );
    }

    #[test]
    fn metadata_only_utility_run_does_not_share_corrupt_or_delete_live_steer_hooks() {
        let args_log = std::env::temp_dir().join(format!(
            "chariox-agy-utility-args-{}-{:08x}.json",
            std::process::id(),
            rand::random::<u32>()
        ));
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-utility-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let script_body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
with open({args_log:?}, "w") as f:
    json.dump({{"argv": sys.argv[1:], "hook_env": os.environ.get("CHARIOX_ANTIGRAVITY_STEER_HOOK_DIR")}}, f)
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
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"protocolVersion": 1, "agentCapabilities": {{}}}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": "ag-utility-1", "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}} )
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": "mode", "currentValue": msg["params"]["value"]}}]}}}})
    elif method == "session/prompt":
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": "ag-utility-1", "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "UTILITY_OK"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            args_log = args_log.display().to_string(),
        );
        fs::write(&script, script_body).expect("utility mock script should write");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
            .expect("utility mock script should be executable");

        let request = LaunchProviderRequest::new(
            "session-utility",
            "antigravity",
            "antigravity",
            "default",
            "default",
        )
        .with_agent_id("agent-utility")
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);

        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: vec![
                "acp".to_string(),
                "--gemini-dir".to_string(),
                "/tmp/agy-profile-a".to_string(),
                "--app-data-dir".to_string(),
                "antigravity-acp".to_string(),
                "--dangerously-skip-permissions".to_string(),
            ],
            pty_env: BTreeMap::from([
                (
                    "CHARIOX_ANTIGRAVITY_GEMINI_DIR".to_string(),
                    "/tmp/agy-profile-a".to_string(),
                ),
                (
                    "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(),
                    "1".to_string(),
                ),
                ("AGY_ACP_FORCE_FILE_STORAGE".to_string(), "1".to_string()),
                (
                    "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
                    "true".to_string(),
                ),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        // 1. Verify set_metadata_only_discovery strips --add-dir, --dangerously-skip-permissions,
        //    steer env var, and bubblewrap --bind for the steer hook dir while keeping profile args.
        let mut bwrap_launch = launch.clone();
        bwrap_launch.pty_program = Some("/usr/bin/bwrap".to_string());
        let hook_text = hook_root.display().to_string();
        let mut bwrap_args = vec![
            "--setenv".to_string(),
            "CHARIOX_MANAGED_PROVIDER_ISOLATION".to_string(),
            "1".to_string(),
            "--chdir".to_string(),
            "/workspace".to_string(),
            "--dir".to_string(),
            hook_text.clone(),
            "--bind".to_string(),
            hook_text.clone(),
            hook_text.clone(),
            "--".to_string(),
            script.display().to_string(),
        ];
        bwrap_args.extend(launch.pty_args.clone());
        bwrap_launch.pty_args = bwrap_args;
        let mut bwrap_utility = RuntimeProviderRun::new("run-bwrap", &request, bwrap_launch);
        bwrap_utility.set_metadata_only_discovery(std::env::temp_dir());
        assert!(
            !bwrap_utility
                .pty_env()
                .contains_key(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV),
            "metadata-only discovery must strip steer hook dir env"
        );
        assert!(
            !bwrap_utility.pty_args().iter().any(|arg| arg == &hook_text),
            "metadata-only discovery must strip both --add-dir and bwrap --bind for live steer hook root: {:?}",
            bwrap_utility.pty_args()
        );
        assert!(
            !bwrap_utility
                .pty_args()
                .iter()
                .any(|arg| arg == "--dangerously-skip-permissions"),
            "metadata-only discovery must not inherit yolo flag"
        );
        assert!(
            bwrap_utility
                .pty_args()
                .windows(2)
                .any(|pair| pair == ["--gemini-dir", "/tmp/agy-profile-a"]),
            "metadata-only discovery must preserve isolated Antigravity profile args"
        );
        assert_eq!(
            bwrap_utility
                .pty_env()
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );
        assert!(
            !bwrap_utility
                .pty_env()
                .contains_key("AGY_ACP_FORCE_FILE_STORAGE"),
            "retired AGY_ACP_FORCE_FILE_STORAGE must not be kept"
        );

        // 1b. Verify set_metadata_only_discovery preserves macOS sandbox-exec workspace write
        //     fence prefix (`-f <profile.sb> <agy_bin>`) while stripping steer hook and yolo args.
        let mut seatbelt_launch = launch.clone();
        seatbelt_launch.pty_program = Some("/usr/bin/sandbox-exec".to_string());
        let seatbelt_profile = "/tmp/chariox-workspace-write-fences/workspace-deadbeef.sb";
        let mut seatbelt_args = vec![
            "-f".to_string(),
            seatbelt_profile.to_string(),
            script.display().to_string(),
        ];
        seatbelt_args.extend(launch.pty_args.clone());
        seatbelt_launch.pty_args = seatbelt_args;
        let mut seatbelt_utility =
            RuntimeProviderRun::new("run-seatbelt", &request, seatbelt_launch);
        seatbelt_utility.set_metadata_only_discovery(std::env::temp_dir());
        assert_eq!(
            seatbelt_utility.pty_program(),
            Some("/usr/bin/sandbox-exec")
        );
        assert_eq!(
            &seatbelt_utility.pty_args()[..3],
            &[
                "-f".to_string(),
                seatbelt_profile.to_string(),
                script.display().to_string(),
            ],
            "metadata-only discovery must preserve macOS sandbox-exec fence prefix: {:?}",
            seatbelt_utility.pty_args()
        );
        assert!(
            !seatbelt_utility
                .pty_args()
                .iter()
                .any(|arg| arg == &hook_text || arg == "--dangerously-skip-permissions"),
            "seatbelt metadata-only utility must still strip steer hook and yolo flags: {:?}",
            seatbelt_utility.pty_args()
        );
        assert!(
            seatbelt_utility
                .pty_args()
                .windows(2)
                .any(|pair| pair == ["--gemini-dir", "/tmp/agy-profile-a"]),
            "seatbelt metadata-only utility must keep isolated Antigravity profile args"
        );

        // 2. Live run owns the steer hook dir and has a pending steer enqueued.
        let live_run = RuntimeProviderRun::new("run-live", &request, launch);
        let mut live_binding = initialize_antigravity_runtime(&live_run).expect("live init");
        live_binding.state.active_prompt_request_id = Some(99);
        let mut steer = PromptEnvelope::new("live steer", "", Vec::new(), Default::default());
        steer.steering = true;
        submit_antigravity_prompt(&live_run, &mut live_binding.state, &steer)
            .expect("live steer should enqueue");

        // 3. Even if a caller starts a metadata utility on a clone WITHOUT
        //    calling set_metadata_only_discovery first, the utility child must neither load
        //    --add-dir/env nor clear/delete the live run's hook directory on drop.
        let raw_utility = live_run.clone();
        let mut util_binding = live_binding
            .state
            .start_metadata_utility(&raw_utility)
            .expect("utility init should succeed");
        assert!(
            util_binding.state.steer_channel.is_none(),
            "utility runtime must never attach or own the live steer channel"
        );
        let util_out = super::run_antigravity_utility_prompt(
            &raw_utility,
            &mut util_binding.state,
            &PromptEnvelope::new("summarize", "", Vec::new(), Default::default()),
            Duration::from_secs(5),
        )
        .expect("utility prompt should succeed");
        assert_eq!(util_out, "UTILITY_OK");
        drop(util_binding);

        let recorded: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&args_log).expect("args log")).unwrap();
        assert!(recorded["hook_env"].is_null());
        let recorded_argv = recorded["argv"].as_array().unwrap();
        assert!(
            !recorded_argv
                .iter()
                .any(|arg| arg.as_str() == Some(hook_text.as_str())),
            "utility child must not receive --add-dir pointing at live steer hooks: {recorded_argv:?}"
        );
        assert!(
            hook_root.is_dir(),
            "dropping utility runtime must never delete the live steer hook directory"
        );
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "utility runtime must not write stop-allowed into live steer hook directory"
        );
        let unclaimed = live_binding
            .state
            .steer_channel
            .as_ref()
            .unwrap()
            .take_unclaimed_steers();
        assert_eq!(unclaimed.len(), 1);
        assert_eq!(unclaimed[0].user_message, "live steer");

        live_binding.state.active_prompt_request_id = None;
        drop(live_binding);
        let _ = fs::remove_file(&script);
        let _ = fs::remove_file(&args_log);
        assert!(!hook_root.exists());
    }

    #[test]
    fn unclaimed_steers_continue_on_non_no_tool_call_stop_and_surface_on_turn_error() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-reconcile-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let script_body = r#"#!/usr/bin/env python3
import json, sys, time

turn = 0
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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {}}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "ag-reconcile-1", "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": "mode", "currentValue": params.get("value", "default")}]}})
    elif method == "session/prompt":
        turn += 1
        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        if turn == 1:
            # Delay slightly so the kernel can enqueue a steer, then end with max_turn_requests.
            time.sleep(0.15)
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ag-reconcile-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PART1"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "max_turn_requests"}})
        elif turn == 2:
            # Continuation prompt carrying the unclaimed steer!
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "ag-reconcile-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"CONT:{text}"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
        else:
            # Error turn after a steer was already accepted.
            time.sleep(0.15)
            send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32000, "message": "provider internal error"}})
"#;
        fs::write(&script, script_body).expect("reconcile mock script should write");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
            .expect("reconcile mock script should be executable");

        let request = LaunchProviderRequest::new(
            "session-reconcile",
            "antigravity",
            "antigravity",
            "default",
            "default",
        )
        .with_agent_id("agent-reconcile")
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);

        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: vec!["acp".to_string()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-reconcile", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init should succeed");

        // 1. Start Turn 1, enqueue steer, then simulate Stop(MAX_TURNS) which writes stop-allowed
        //    and leaves the steer unclaimed in pending/.
        let initial = PromptEnvelope::new("start work", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &initial).expect("turn 1 submit");

        let mut steer = PromptEnvelope::new(
            "redirect after max_turns",
            "BASE\nTURN_CTX",
            Vec::new(),
            Default::default(),
        );
        steer.hidden_base = "BASE".to_string();
        steer.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &steer).expect("steer 1 enqueue");

        let mut hook_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("stop hook spawn");
        hook_child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(br#"{"hookEventName":"Stop","terminationReason":"MAX_TURNS"}"#)
            .unwrap();
        let hook_out = hook_child.wait_with_output().expect("stop hook output");
        assert!(hook_out.status.success());
        assert!(hook_root.join("stop-allowed").exists());

        // Drain until Turn 1 completes: kernel must continue with unclaimed steer instead of dropping it!
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        let mut completed = false;
        let mut terminal_failure = None;
        while Instant::now() < deadline && !completed {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            if batch.terminal_failure.is_some() {
                terminal_failure = batch.terminal_failure;
            }
            if batch.prompt_completed {
                completed = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(completed, "continued turn should complete");
        assert!(
            terminal_failure.is_none(),
            "unexpected failure: {terminal_failure:?}"
        );
        assert!(output.contains("PART1"), "missing initial output: {output}");
        assert!(
            output.contains("CONT:")
                && output.contains("redirect after max_turns")
                && output.contains("TURN_CTX"),
            "unclaimed steer after MAX_TURNS must be delivered via continuation: {output}"
        );
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "continuation must clear stop-allowed fence"
        );

        // 2. Start Turn 3 (which returns an ACP error), enqueue steer before error arrives.
        let turn3 = PromptEnvelope::new("will error", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn3).expect("turn 3 submit");
        let mut error_steer =
            PromptEnvelope::new("steer before error", "", Vec::new(), Default::default());
        error_steer.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &error_steer)
            .expect("steer before error enqueue");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut err_completed = false;
        let mut err_failure = None;
        let mut err_notices = Vec::new();
        while Instant::now() < deadline && !err_completed {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.terminal_failure.is_some() {
                err_failure = batch.terminal_failure;
            }
            err_notices.extend(batch.notices);
            if batch.prompt_completed {
                err_completed = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(err_completed, "errored turn should complete");
        let failure_text = err_failure.expect("errored turn must report terminal_failure");
        assert!(
            failure_text.contains("provider internal error")
                && failure_text.contains("1 follow-up message was not delivered"),
            "terminal_failure must surface both error and undelivered steer: {failure_text}"
        );
        assert!(
            err_notices
                .iter()
                .any(|notice| notice.contains("1 follow-up message was not delivered")),
            "notices must surface undelivered steer: {err_notices:?}"
        );
        assert!(
            binding
                .state
                .steer_channel
                .as_ref()
                .unwrap()
                .take_unclaimed_steers()
                .is_empty(),
            "pending steers must be reconciled and drained on turn error"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
        assert!(!hook_root.exists());
    }

    #[test]
    fn row1421_quiet_turn_stays_alive_without_policing_and_completes_when_provider_finishes() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1421-quiet-turn");
        let script = dir.path().join("mock-acp-r1421-quiet.py");
        let gate_silent = dir.path().join("gate-silent");
        let gate_partial = dir.path().join("gate-partial");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

GATE_SILENT = {gate_silent:?}
GATE_PARTIAL = {gate_partial:?}
session_id = "ag-r1421-quiet-1"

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
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        text = " ".join(b.get("text", "") for b in (params.get("prompt") or []) if b.get("type") == "text")
        if "QUIET_BEFORE_OUTPUT" in text:
            deadline = time.time() + 10.0
            while not os.path.exists(GATE_SILENT) and time.time() < deadline:
                time.sleep(0.02)
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "SILENT_TURN_DONE"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
        elif "QUIET_AFTER_PARTIAL" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "PARTIAL_OK "}}}}}}}})
            deadline = time.time() + 10.0
            while not os.path.exists(GATE_PARTIAL) and time.time() < deadline:
                time.sleep(0.02)
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "FINAL_OK"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_silent = gate_silent.display().to_string(),
            gate_partial = gate_partial.display().to_string(),
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let initial_pid = binding.state.child_pid();

        // Turn 1: quiet before first output stays alive on the same child and finishes cleanly.
        let turn1 = PromptEnvelope::new("QUIET_BEFORE_OUTPUT", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn1");
        for _ in 0..5 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                !batch.prompt_completed && batch.terminal_failure.is_none(),
                "quiet unacknowledged turn must not be errored or settled by kernel policing"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            binding.state.child_pid(),
            initial_pid,
            "quiet turn must not restart the provider child"
        );
        fs::write(&gate_silent, "go").expect("release silent gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t1_out = String::new();
        let mut t1_done = false;
        while Instant::now() < deadline && !t1_done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    t1_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                t1_done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            t1_done && t1_out.contains("SILENT_TURN_DONE"),
            "got: {t1_out}"
        );

        // Turn 2: quiet after partial output stays alive and completes cleanly on the same child.
        let turn2 = PromptEnvelope::new("QUIET_AFTER_PARTIAL", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn2).expect("submit turn2");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t2_out = String::new();
        while Instant::now() < deadline && !t2_out.contains("PARTIAL_OK") {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    t2_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(!batch.prompt_completed && batch.terminal_failure.is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        for _ in 0..5 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                !batch.prompt_completed && batch.terminal_failure.is_none(),
                "quiet turn after partial output must stay alive while provider process runs"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        fs::write(&gate_partial, "go").expect("release partial gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t2_done = false;
        while Instant::now() < deadline && !t2_done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    t2_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                t2_done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t2_done && t2_out.contains("FINAL_OK"), "got: {t2_out}");
        assert_eq!(binding.state.child_pid(), initial_pid);
        drop(binding);
    }

    #[test]
    fn stdout_closed_mid_turn_settles_immediately_even_while_child_still_runs() {
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-stdout-eof-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-eof-sess-1"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        text = " ".join(b.get("text", "") for b in (params.get("prompt") or []) if b.get("type") == "text")
        if "CLOSE_STDOUT" in text:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "BEFORE_EOF"}}}})
            sys.stdout.flush()
            os.close(1)
            time.sleep(30)
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "AFTER_EOF_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let turn1 = PromptEnvelope::new("CLOSE_STDOUT", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit");

        // Without backdating the watchdog, stdout EOF must settle the active turn immediately.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut settled = None;
        while Instant::now() < deadline {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.prompt_completed {
                settled = Some(batch);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let settled = settled.expect("stdout EOF must settle turn immediately");
        assert!(settled.terminal_failure.is_some());
        assert!(settled.turn_outcome.is_some());
        assert_eq!(
            settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-eof-sess-1")
        );

        // Next prompt restarts and completes cleanly.
        let turn2 = PromptEnvelope::new("NEXT_OK", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn2).expect("submit turn2");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t2_done = false;
        while Instant::now() < deadline && !t2_done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                t2_done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            t2_done,
            "follow-up turn must complete after stdout EOF settlement"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
    }

    #[test]
    fn mid_turn_stop_and_resumed_invocations_do_not_block_steering() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-r930-steer-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r930-sess-1"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        # Emit a delayed active-turn chunk after 400ms, then wait for abort/drop.
        time.sleep(0.4)
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "RESUMED_CHUNK"}}}})
        time.sleep(30)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut request =
            LaunchProviderRequest::new("session-r930", "antigravity", "antigravity", "default", "")
                .with_working_directory(std::env::temp_dir())
                .with_execution_mode(AgentExecutionMode::Build)
                .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:test-r930".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("managed launch must attach steer hooks");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();
        request.working_directory = Some(std::env::temp_dir());
        let run = RuntimeProviderRun::new("run-r930", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let run_hook = |payload: &str| -> String {
            let mut child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn steer hook");
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(payload.as_bytes())
                .unwrap();
            let out = child.wait_with_output().expect("hook output");
            assert!(out.status.success(), "hook failed: {:?}", out.stderr);
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        let turn1 = PromptEnvelope::new("long turn", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        // 1. Mid-turn Stop with fullyIdle=false must NOT write stop-allowed.
        let out = run_hook(
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":false}"#,
        );
        assert!(out.contains(r#""decision":"allow""#), "got {out}");
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "mid-turn Stop with fullyIdle=false must not publish stop-allowed"
        );

        // 2. Mid-turn Stop with continuationActive=true must NOT write stop-allowed.
        let _ = run_hook(
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"continuationActive":true}"#,
        );
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "Stop with continuationActive=true must not publish stop-allowed"
        );

        // 3. Final Stop (fullyIdle=true, continuationActive=false) publishes fresh stop-allowed
        //    and blocks an immediate steer with steer_not_submitted (Dekker fence holds).
        let _ = run_hook(
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"continuationActive":false}"#,
        );
        assert!(hook_root.join("stop-allowed").exists());
        let mut blocked =
            PromptEnvelope::new("during final stop", "", Vec::new(), Default::default());
        blocked.steering = true;
        let err = submit_antigravity_prompt(&run, &mut binding.state, &blocked)
            .expect_err("fresh stop-allowed must block steer");
        assert!(matches!(
            err,
            crate::error::DaemonError::ProviderPromptSteerRejected { .. }
        ));

        // 4. PreInvocation clears stop-allowed when the agent resumes.
        let _ = run_hook(r#"{"hookEventName":"PreInvocation","invocationNum":0}"#);
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "PreInvocation must clear stop-allowed"
        );

        // 5. PostInvocation also clears stop-allowed.
        fs::write(hook_root.join("stop-allowed"), "1").unwrap();
        let _ = run_hook(r#"{"hookEventName":"PostInvocation","invocationNum":0}"#);
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "PostInvocation must clear stop-allowed"
        );

        // 6. Kernel session/update progress clears stop-allowed too (defense in depth).
        fs::write(hook_root.join("stop-allowed"), "1").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_chunk = false;
        while Instant::now() < deadline && !saw_chunk {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch
                .chunks
                .iter()
                .any(|c| String::from_utf8_lossy(&c.bytes).contains("RESUMED_CHUNK"))
            {
                saw_chunk = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_chunk, "must receive active-turn session/update chunk");
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "active-turn session/update must clear stop-allowed"
        );

        // 7. A stale stop-allowed (>5s old) from an earlier mid-turn Stop is cleared on steer.
        let fence = hook_root.join("stop-allowed");
        fs::write(&fence, "1").unwrap();
        let status = Command::new("python3")
            .arg("-c")
            .arg("import os, sys, time; p=sys.argv[1]; t=time.time()-10; os.utime(p, (t, t))")
            .arg(&fence)
            .status()
            .expect("backdate fence mtime");
        assert!(status.success());

        let mut steer_after_stale = PromptEnvelope::new(
            "steer after stale fence",
            "",
            Vec::new(),
            Default::default(),
        );
        steer_after_stale.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &steer_after_stale)
            .expect("stale stop-allowed must be cleared and allow steering");
        assert!(!fence.exists(), "stale fence must be removed");

        drop(binding);
        let _ = fs::remove_file(&script);
        assert!(!hook_root.exists());
    }

    #[test]
    fn statusless_tool_update_and_extra_terminal_statuses_clear_active_tools() {
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-r944-tools-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r944-tools-1"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "tool-1", "name": "run_command"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": "completed"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "content": [{"type": "text", "text": "trailing diff"}]}}})
        for idx, term in enumerate(["done", "succeeded", "success", "finished", "aborted", "timed_out", "timeout"]):
            tid = f"term-{idx}"
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": tid, "name": "run_command", "status": "in_progress"}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": tid, "status": term}}})
        time.sleep(30)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("tool trailing update", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut tool_updates = 0usize;
        while Instant::now() < deadline && tool_updates < 17 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            tool_updates += batch
                .chunks
                .iter()
                .filter(|chunk| chunk.kind == TerminalOutputKind::ProviderTool)
                .count();
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(tool_updates, 17, "must observe all tool_call/update frames");
        assert!(
            binding.state.active_tool_ids.is_empty(),
            "status-less trailing tool_call_update and extra terminal statuses must not leave active_tool_ids wedged: {:?}",
            binding.state.active_tool_ids
        );

        let still_alive = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            !still_alive.prompt_completed && still_alive.terminal_failure.is_none(),
            "quiet turn after completed tools stays alive while provider process runs"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
    }

    #[test]
    fn final_stop_with_withheld_response_settles_output_and_empty_turns_so_queued_prompt_runs() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-r944-stop-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let trace_file = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-r944-stop-trace-{}-{:08x}.jsonl",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = format!(
            r#"#!/usr/bin/env python3
import json, sys, time

TRACE = {trace:?}
session_id = "ag-r944-stop-sess-1"

def log(event):
    with open(TRACE, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(event) + "\n")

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
        log({{"method": method, "sessionId": params.get("sessionId")}})
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        text = " ".join(b.get("text", "") for b in (params.get("prompt") or []) if b.get("type") == "text")
        log({{"method": "session/prompt", "text": text, "sessionId": params.get("sessionId")}})
        if "WITHHOLD_WITH_OUTPUT" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "FINAL_ANSWER_BEFORE_HANG"}}}}}}}})
            time.sleep(30)
        elif "WITHHOLD_EMPTY" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_thought_chunk", "content": {{"type": "text", "text": "only thinking, no final message"}}}}}}}})
            time.sleep(30)
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "QUEUED_OK:" + text}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            trace = trace_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request =
            LaunchProviderRequest::new("session-r944", "antigravity", "antigravity", "default", "")
                .with_working_directory(std::env::temp_dir())
                .with_execution_mode(AgentExecutionMode::Build)
                .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:test-r944".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(std::env::temp_dir()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r944", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let invoke_final_stop = || {
            let mut child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn steer hook");
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(
                    br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"continuationActive":false}"#,
                )
                .unwrap();
            let out = child.wait_with_output().expect("hook output");
            assert!(out.status.success(), "hook failed: {:?}", out.stderr);
            assert!(hook_root.join("stop-allowed").exists());
        };
        let backdate_stop_allowed = |seconds_ago: u64| {
            let fence = hook_root.join("stop-allowed");
            let status = Command::new("python3")
                .arg("-c")
                .arg("import os, sys, time; p=sys.argv[1]; t=time.time()-float(sys.argv[2]); os.utime(p, (t, t))")
                .arg(&fence)
                .arg(seconds_ago.to_string())
                .status()
                .expect("backdate fence mtime");
            assert!(status.success());
        };

        // Turn 1: emits assistant text, then ACP withholds session/prompt response after final Stop.
        let t1 = PromptEnvelope::new("WITHHOLD_WITH_OUTPUT", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &t1).expect("submit t1");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_t1 = false;
        while Instant::now() < deadline && !saw_t1 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch
                .chunks
                .iter()
                .any(|c| String::from_utf8_lossy(&c.bytes).contains("FINAL_ANSWER_BEFORE_HANG"))
            {
                saw_t1 = true;
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_t1, "must observe assistant output before final Stop");

        // Simulate a stale leaked tool id plus final idle Stop.
        binding
            .state
            .active_tool_ids
            .insert("leaked-tool".to_string());
        invoke_final_stop();

        // Inside grace window: stays active and rejects steers into the queue.
        let before_grace =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain before grace");
        assert!(!before_grace.prompt_completed);
        let mut racing_steer =
            PromptEnvelope::new("queued during grace", "", Vec::new(), Default::default());
        racing_steer.steering = true;
        assert!(matches!(
            submit_antigravity_prompt(&run, &mut binding.state, &racing_steer),
            Err(crate::error::DaemonError::ProviderPromptSteerRejected { .. })
        ));

        // Past idle-settle grace (6 s): settles cleanly as completed, preserves session_id, retires child.
        backdate_stop_allowed(6);
        let t1_settled =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain t1 settle");
        assert!(t1_settled.prompt_completed, "idle stopped turn must settle");
        assert!(
            t1_settled.terminal_failure.is_none(),
            "turn with assistant output + final Stop must settle cleanly: {:?}",
            t1_settled.terminal_failure
        );
        assert_eq!(t1_settled.completions.len(), 1);
        assert_eq!(
            t1_settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-r944-stop-sess-1")
        );
        assert!(!hook_root.join("stop-allowed").exists());

        // Turn 2: emits only thinking (no final assistant message), final Stop, withheld response.
        let t2 = PromptEnvelope::new("WITHHOLD_EMPTY", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &t2).expect("submit t2");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_thought = false;
        while Instant::now() < deadline && !saw_thought {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch
                .chunks
                .iter()
                .any(|c| c.kind == TerminalOutputKind::ProviderReasoning)
            {
                saw_thought = true;
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_thought, "must observe thinking chunk before final Stop");
        invoke_final_stop();
        backdate_stop_allowed(6);
        let t2_settled =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain t2 settle");
        assert!(t2_settled.prompt_completed, "empty idle turn must settle");
        let t2_err = t2_settled
            .terminal_failure
            .as_deref()
            .expect("empty idle turn must report diagnostic terminal_failure");
        assert!(
            t2_err.contains("finished without sending a reply"),
            "unexpected diagnostic: {t2_err}"
        );
        assert!(t2_settled.turn_outcome.is_some());
        assert_eq!(
            t2_settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-r944-stop-sess-1")
        );

        // Turn 3: queued follow-up resumes the preserved session and completes normally.
        let t3 = PromptEnvelope::new("FOLLOW_UP_AFTER_IDLE", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &t3).expect("submit t3");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t3_done = false;
        let mut t3_out = String::new();
        while Instant::now() < deadline && !t3_done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    t3_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                t3_done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t3_done, "follow-up turn must complete cleanly");
        assert!(
            t3_out.contains("QUEUED_OK:FOLLOW_UP_AFTER_IDLE"),
            "got: {t3_out}"
        );

        let trace = fs::read_to_string(&trace_file).unwrap_or_default();
        assert_eq!(
            trace.matches(r#""method": "session/resume""#).count(),
            2,
            "both post-settle follow-ups must resume preserved session_id: {trace}"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
        let _ = fs::remove_file(&trace_file);
        assert!(!hook_root.exists());
    }

    #[test]
    fn a_closed_spawn_gate_refuses_the_antigravity_restart() {
        let script = write_mock_acp_script("gate-restart");
        let run = mock_run(&script, "gemini-4-neon", None);
        let gate = crate::provider::ProviderSpawnGate::default();
        let mut binding = super::initialize_antigravity_runtime_with_credentials(
            &run,
            &crate::provider::ProviderCredentialEnvironment::default(),
            &gate,
        )
        .expect("init");
        let _ = binding.state.child.kill();
        let _ = binding.state.child.wait();

        // Shutdown closes the store's gate before it ends the runs.
        gate.close();
        let env = PromptEnvelope::new("hi", "", Vec::new(), Default::default());
        let error = submit_antigravity_prompt(&run, &mut binding.state, &env)
            .expect_err("a stopping kernel must not restart agy");
        assert!(
            error.to_string().contains("the kernel is stopping"),
            "{error}"
        );
        assert!(
            binding.state.child.try_wait().unwrap().is_some(),
            "no replacement agy child may start after the gate closed"
        );
        drop(binding);
        let _ = fs::remove_file(script);
    }

    #[test]
    fn a_closed_spawn_gate_refuses_the_antigravity_utility_child() {
        let script = write_mock_acp_script("gate-utility");
        let run = mock_run(&script, "gemini-4-neon", None);
        let gate = crate::provider::ProviderSpawnGate::default();
        let live = super::initialize_antigravity_runtime_with_credentials(
            &run,
            &crate::provider::ProviderCredentialEnvironment::default(),
            &gate,
        )
        .expect("live init");
        gate.close();
        let mut utility_run = run.clone();
        utility_run.set_metadata_only_discovery(std::env::temp_dir());
        let error = match live.state.start_metadata_utility(&utility_run) {
            Ok(_) => panic!("a stopping kernel must not start a utility agy child"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("the kernel is stopping"),
            "{error}"
        );
        drop(live);
        let _ = fs::remove_file(script);
    }

    #[cfg(unix)]
    #[test]
    fn the_metadata_utility_child_gets_no_project_environment_values() {
        let _guard = crate::env_lock::lock();
        let temp = crate::test_support::TestTempDir::new("agy-utility-credentials");
        let report = temp.path().join("report.jsonl");
        let script = temp.path().join("mock-agy.py");
        fs::write(
            &script,
            format!(
                r#"#!/usr/bin/env python3
import json, os, sys

with open({report:?}, "a") as f:
    f.write(json.dumps({{"secret": os.environ.get("R_PROJECT_SECRET")}}) + "\n")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("method") == "initialize":
        sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": msg.get("id"), "result": {{"protocolVersion": 1}}}}) + "\n")
        sys.stdout.flush()
"#,
                report = report.display().to_string()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let run = mock_run(&script, "gemini-4-neon", None);
        // The run's credential environment carries Project Environment and Vault values.
        let mut credentials = crate::provider::ProviderCredentialEnvironment::default();
        credentials.insert(
            "R_PROJECT_SECRET",
            zeroize::Zeroizing::new("project-value".to_string()),
        );
        let live = super::initialize_antigravity_runtime_with_credentials(
            &run,
            &credentials,
            &crate::provider::ProviderSpawnGate::default(),
        )
        .expect("live init");
        let mut utility_run = run.clone();
        utility_run.set_metadata_only_discovery(temp.path().to_path_buf());
        let utility = live
            .state
            .start_metadata_utility(&utility_run)
            .expect("utility init");
        drop(utility);
        drop(live);

        let starts: Vec<serde_json::Value> = fs::read_to_string(&report)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert_eq!(
            starts[0]["secret"], "project-value",
            "the live child keeps its values"
        );
        assert!(
            starts[1]["secret"].is_null(),
            "the metadata-only utility child must get no Project Environment value: {starts:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn runtime_spawns_inside_process_domain_scrubs_ambient_secrets_and_reaps_subtree_on_drop() {
        let _guard = crate::env_lock::lock();
        let temp = crate::test_support::TestTempDir::new("agy-r982-containment");
        let report_path = temp.path().join("report.json");
        let script = temp.path().join("mock-agy.py");
        fs::write(
            &script,
            format!(
                r#"#!/usr/bin/env python3
import json, os, subprocess, sys

sleeper = subprocess.Popen(["sleep", "60"])
with open({report:?}, "w") as f:
    json.dump({{
        "pid": os.getpid(),
        "grandchild_pid": sleeper.pid,
        "openai": os.environ.get("OPENAI_API_KEY"),
        "anthropic": os.environ.get("ANTHROPIC_API_KEY"),
        "gemini": os.environ.get("GEMINI_API_KEY"),
        "run_id": os.environ.get("CHARIOX_PROVIDER_RUN_ID"),
    }}, f)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("method") == "initialize":
        sys.stdout.write(json.dumps({{
            "jsonrpc": "2.0",
            "id": msg.get("id"),
            "result": {{"protocolVersion": 1}}
        }}) + "\n")
        sys.stdout.flush()
"#,
                report = report_path.display().to_string()
            ),
        )
        .expect("write mock script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let prev_openai = std::env::var_os("OPENAI_API_KEY");
        let prev_anthropic = std::env::var_os("ANTHROPIC_API_KEY");
        let prev_gemini = std::env::var_os("GEMINI_API_KEY");
        std::env::set_var("OPENAI_API_KEY", "sk-ambient-openai");
        std::env::set_var("ANTHROPIC_API_KEY", "sk-ambient-anthropic");
        std::env::set_var("GEMINI_API_KEY", "sk-ambient-gemini");

        let mut request = LaunchProviderRequest::new(
            "session-r982",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_agent_id("agent-r982")
        .with_working_directory(temp.path().to_path_buf());
        request.provider_env_remove = Vec::new();
        let run = RuntimeProviderRun::new(
            "provider-run-r982",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some(script.display().to_string()),
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(temp.path().to_path_buf()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            },
        );

        let binding = initialize_antigravity_runtime(&run);

        match prev_openai {
            Some(v) => std::env::set_var("OPENAI_API_KEY", v),
            None => std::env::remove_var("OPENAI_API_KEY"),
        }
        match prev_anthropic {
            Some(v) => std::env::set_var("ANTHROPIC_API_KEY", v),
            None => std::env::remove_var("ANTHROPIC_API_KEY"),
        }
        match prev_gemini {
            Some(v) => std::env::set_var("GEMINI_API_KEY", v),
            None => std::env::remove_var("GEMINI_API_KEY"),
        }

        let binding = binding.expect("antigravity runtime should initialize inside ProcessDomain");
        assert!(
            binding.state.has_process_domain(),
            "Antigravity runtime must hold a kernel-managed ProcessDomain"
        );
        let child_pid = binding.state.child_pid();
        let report: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&report_path).expect("read report"))
                .expect("parse report");
        assert_eq!(report["pid"].as_u64(), Some(u64::from(child_pid)));
        assert_eq!(report["openai"], serde_json::Value::Null);
        assert_eq!(report["anthropic"], serde_json::Value::Null);
        assert_eq!(report["gemini"], serde_json::Value::Null);
        assert_eq!(report["run_id"], "provider-run-r982");

        let grandchild_pid = report["grandchild_pid"].as_u64().expect("grandchild pid") as i32;
        assert_eq!(
            unsafe { libc::kill(grandchild_pid, 0) },
            0,
            "grandchild must be alive before stop"
        );

        drop(binding);

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let child_gone = unsafe { libc::kill(child_pid as i32, 0) } != 0;
            let grand_gone = unsafe { libc::kill(grandchild_pid, 0) } != 0;
            if child_gone && grand_gone {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_ne!(
            unsafe { libc::kill(child_pid as i32, 0) },
            0,
            "Antigravity child PID must be reaped on drop"
        );
        assert_ne!(
            unsafe { libc::kill(grandchild_pid, 0) },
            0,
            "Antigravity grandchild PID must be terminated on drop"
        );
    }

    #[test]
    fn row818_antigravity_invoke_subagent_and_tool_update_preserve_name_and_mark_background() {
        let script = write_mock_acp_script("row818-subagent");
        let run = mock_run(&script, "gemini-3.8-flash", Some("low"));
        let mut binding =
            initialize_antigravity_runtime(&run).expect("mock antigravity runtime should init");
        let mut batch = crate::provider::ProviderPromptSignalBatch::default();

        // 1. ACP starts invoke_subagent via tool_call.
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-mock-session-1",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call_sub_1",
                        "name": "invoke_subagent",
                        "status": "in_progress",
                        "title": "Spawn helper",
                        "args": {"Role": "Builder", "Prompt": "run cargo test"}
                    }
                }
            }),
            None,
            &mut batch,
        )
        .unwrap();

        // 2. ACP completes the launch RPC via tool_call_update omitting `name`.
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-mock-session-1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_sub_1",
                        "status": "completed",
                        "rawOutput": {"conversationId": "sub-conv-1"}
                    }
                }
            }),
            None,
            &mut batch,
        )
        .unwrap();

        drop(binding);
        let _ = fs::remove_file(&script);

        assert_eq!(batch.chunks.len(), 2);
        let completed: serde_json::Value =
            serde_json::from_slice(&batch.chunks[1].bytes).expect("tool chunk JSON");
        assert_eq!(
            completed["tool"], "invoke_subagent",
            "tool_call_update without name must preserve the tool name: {completed}"
        );
        assert_eq!(
            completed["background"], true,
            "invoke_subagent launch must be marked background while session/prompt stays open: {completed}"
        );
        assert!(
            completed
                .get("finished_at_ms")
                .is_some_and(serde_json::Value::is_null),
            "background subagent launch must carry finished_at_ms=null: {completed}"
        );
    }

    #[test]
    fn system_prompt_append_delivers_hidden_base_once_and_only_turn_context_inline() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-row60-hidden-base");
        let script_path = dir.path().join("mock-acp-record.py");
        let log_path = dir.path().join("requests.jsonl");
        let script = r#"#!/usr/bin/env python3
import json, os, sys

log_path = os.environ["MOCK_LOG_PATH"]
append_supported = os.environ.get("MOCK_APPEND_SUPPORTED", "1") == "1"
fail_first_prompt = os.environ.get("MOCK_FAIL_FIRST_PROMPT", "0") == "1"
prompt_count = 0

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
    params = msg.get("params") or {}
    with open(log_path, "a", encoding="utf-8") as handle:
        handle.write(json.dumps({"method": method, "params": params}) + "\n")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Mock Antigravity ACP", "version": "1.5.24"},
                "agentCapabilities": {
                    "loadSession": True,
                    "_meta": {"antigravity": {"systemPrompt": {"append": append_supported}}},
                },
            },
        })
    elif method in ("session/new", "session/resume"):
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "ag-row60-sess",
                "configOptions": [
                    {"id": "model", "category": "model", "type": "select", "currentValue": "gemini-4-neon", "options": [{"value": "gemini-4-neon", "name": "Gemini 4 Neon"}]},
                    {"id": "thought_level", "category": "thought_level", "type": "select", "currentValue": "low", "options": [{"value": "low", "name": "Low"}]},
                    {"id": "mode", "category": "mode", "type": "select", "currentValue": "default", "options": [{"value": "default", "name": "Default"}]},
                ],
            },
        })
    elif method == "session/prompt":
        prompt_count += 1
        if fail_first_prompt and prompt_count == 1:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32000, "message": "transient prompt failure"},
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"stopReason": "end_turn"},
            })
"#;
        fs::write(&script_path, script).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
            .expect("chmod mock script");

        let make_run = |append_supported: bool, fail_first: bool, log: &std::path::Path| {
            let req = LaunchProviderRequest::new(
                "session-row60",
                "antigravity",
                "antigravity",
                "default",
                "gemini-4-neon",
            )
            .with_working_directory(dir.path().to_path_buf())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo);
            let mut env = BTreeMap::new();
            env.insert("MOCK_LOG_PATH".to_string(), log.display().to_string());
            env.insert(
                "MOCK_APPEND_SUPPORTED".to_string(),
                if append_supported { "1" } else { "0" }.to_string(),
            );
            env.insert(
                "MOCK_FAIL_FIRST_PROMPT".to_string(),
                if fail_first { "1" } else { "0" }.to_string(),
            );
            let launch = ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some(script_path.display().to_string()),
                pty_args: Vec::new(),
                pty_env: env,
                pty_env_remove: Vec::new(),
                working_directory: Some(dir.path().to_path_buf()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            };
            RuntimeProviderRun::new("run-ag-row60", &req, launch)
        };
        let make_envelope = |base: &str, turn_ctx: &str, user: &str| {
            let mut envelope = PromptEnvelope::new(
                user.to_string(),
                format!("{base}\n\n{turn_ctx}"),
                Vec::new(),
                Default::default(),
            );
            envelope.hidden_base = base.to_string();
            envelope
        };
        let drain_turn = |run: &RuntimeProviderRun, state: &mut super::AntigravityRuntimeState| {
            for _ in 0..50 {
                let batch = drain_antigravity_events(run, state, None).expect("drain");
                if batch.prompt_completed {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("turn did not complete");
        };

        // Case 1: ACP advertises systemPrompt.append = true.
        let run = make_run(true, false, &log_path);
        let mut binding = initialize_antigravity_runtime(&run).expect("init append=true");
        let base_v1 = "RUNTIME_BASE_BLOCK_5KB_EQUIVALENT";
        let base_v2 = "UPDATED_RUNTIME_BASE_BLOCK";

        submit_antigravity_prompt(
            &run,
            &mut binding.state,
            &make_envelope(base_v1, "<turn-1-work>", "hello turn 1"),
        )
        .expect("turn 1");
        drain_turn(&run, &mut binding.state);

        submit_antigravity_prompt(
            &run,
            &mut binding.state,
            &make_envelope(base_v1, "<turn-2-work>", "hello turn 2"),
        )
        .expect("turn 2");
        drain_turn(&run, &mut binding.state);

        submit_antigravity_prompt(
            &run,
            &mut binding.state,
            &make_envelope(base_v2, "<turn-3-work>", "hello turn 3"),
        )
        .expect("turn 3");
        drain_turn(&run, &mut binding.state);

        submit_antigravity_prompt(
            &run,
            &mut binding.state,
            &make_envelope(base_v2, "<turn-4-work>", "hello turn 4"),
        )
        .expect("turn 4");
        drain_turn(&run, &mut binding.state);
        drop(binding);

        let recorded: Vec<serde_json::Value> = fs::read_to_string(&log_path)
            .expect("read log")
            .lines()
            .map(|line| serde_json::from_str(line).expect("json line"))
            .collect();
        let session_news: Vec<&serde_json::Value> = recorded
            .iter()
            .filter(|entry| entry["method"] == "session/new")
            .collect();
        assert_eq!(session_news.len(), 1);
        assert_eq!(
            session_news[0]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"], base_v1,
            "session/new must receive only conversation-stable hidden_base, not per-turn tags"
        );
        let prompts: Vec<String> = recorded
            .iter()
            .filter(|entry| entry["method"] == "session/prompt")
            .map(|entry| {
                entry["params"]["prompt"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        assert_eq!(prompts.len(), 4);
        assert!(prompts[0].contains("<turn-1-work>"), "{}", prompts[0]);
        assert!(
            !prompts[0].contains(base_v1),
            "turn 1 must not duplicate hidden_base inline: {}",
            prompts[0]
        );
        assert!(prompts[1].contains("<turn-2-work>"), "{}", prompts[1]);
        assert!(
            !prompts[1].contains(base_v1),
            "turn 2 must not re-send hidden_base inline: {}",
            prompts[1]
        );
        assert!(
            prompts[2].contains(base_v2) && prompts[2].contains("<turn-3-work>"),
            "changed hidden_base must be delivered inline once: {}",
            prompts[2]
        );
        assert!(
            prompts[3].contains("<turn-4-work>") && !prompts[3].contains(base_v2),
            "turn 4 must not re-send updated hidden_base: {}",
            prompts[3]
        );

        // Case 2: ACP advertises systemPrompt.append = false (inline fallback still delivers hidden_base only once).
        let log_fallback = dir.path().join("requests-fallback.jsonl");
        let run_fb = make_run(false, false, &log_fallback);
        let mut binding_fb = initialize_antigravity_runtime(&run_fb).expect("init append=false");
        submit_antigravity_prompt(
            &run_fb,
            &mut binding_fb.state,
            &make_envelope(base_v1, "<fb-turn-1>", "fb 1"),
        )
        .expect("fb turn 1");
        drain_turn(&run_fb, &mut binding_fb.state);
        submit_antigravity_prompt(
            &run_fb,
            &mut binding_fb.state,
            &make_envelope(base_v1, "<fb-turn-2>", "fb 2"),
        )
        .expect("fb turn 2");
        drain_turn(&run_fb, &mut binding_fb.state);
        drop(binding_fb);

        let fb_prompts: Vec<String> = fs::read_to_string(&log_fallback)
            .expect("read fb log")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json"))
            .filter(|entry| entry["method"] == "session/prompt")
            .map(|entry| {
                entry["params"]["prompt"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        assert_eq!(fb_prompts.len(), 2);
        assert!(fb_prompts[0].contains(base_v1) && fb_prompts[0].contains("<fb-turn-1>"));
        assert!(!fb_prompts[1].contains(base_v1) && fb_prompts[1].contains("<fb-turn-2>"));

        // Case 3: Failed session/prompt JSON-RPC error must not mark hidden_base delivered.
        let log_err = dir.path().join("requests-err.jsonl");
        let run_err = make_run(false, true, &log_err);
        let mut binding_err = initialize_antigravity_runtime(&run_err).expect("init err");
        submit_antigravity_prompt(
            &run_err,
            &mut binding_err.state,
            &make_envelope(base_v1, "<err-turn-1>", "err 1"),
        )
        .expect("err turn 1 submit");
        drain_turn(&run_err, &mut binding_err.state);
        assert!(
            binding_err.state.delivered_hidden_base.is_none(),
            "failed session/prompt must not mark hidden_base delivered"
        );
        submit_antigravity_prompt(
            &run_err,
            &mut binding_err.state,
            &make_envelope(base_v1, "<err-turn-2>", "err 2"),
        )
        .expect("err turn 2 submit");
        drain_turn(&run_err, &mut binding_err.state);
        assert_eq!(
            binding_err.state.delivered_hidden_base.as_deref(),
            Some(base_v1)
        );
        submit_antigravity_prompt(
            &run_err,
            &mut binding_err.state,
            &make_envelope(base_v1, "<err-turn-3>", "err 3"),
        )
        .expect("err turn 3 submit");
        drain_turn(&run_err, &mut binding_err.state);
        drop(binding_err);

        let err_prompts: Vec<String> = fs::read_to_string(&log_err)
            .expect("read err log")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json"))
            .filter(|entry| entry["method"] == "session/prompt")
            .map(|entry| {
                entry["params"]["prompt"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        assert_eq!(err_prompts.len(), 3);
        assert!(err_prompts[0].contains(base_v1));
        assert!(
            err_prompts[1].contains(base_v1),
            "retry turn after failed session/prompt must still include hidden_base: {}",
            err_prompts[1]
        );
        assert!(
            !err_prompts[2].contains(base_v1),
            "subsequent turn after successful delivery must omit hidden_base: {}",
            err_prompts[2]
        );
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_mid_turn_handover_adopts_live_child_and_continues_turn_without_resending_prompt()
    {
        // Handover keeps the old process monitor alive until exec. This test
        // adopts in place, so exiting the test process must release it.
        crate::test_support::isolated_env_test!();
        let tag = format!("{}-{:08x}", std::process::id(), rand::random::<u32>());
        let gate_path = std::env::temp_dir().join(format!("chariox-ag-handover-gate-{tag}"));
        let count_path = std::env::temp_dir().join(format!("chariox-ag-handover-count-{tag}"));
        let script_path = std::env::temp_dir().join(format!("chariox-ag-handover-{tag}.py"));
        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

gate = {gate:?}
count_file = {count:?}
prompt_count = 0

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
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": 1,
                "agentCapabilities": {{"_meta": {{"antigravity": {{"systemPrompt": {{"append": True}}}}}}}}
            }}
        }})
    elif method == "session/new":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "sessionId": "ag-handover-session-1",
                "configOptions": [
                    {{"id": "model", "category": "model", "type": "select", "currentValue": "gemini-4-carbon", "options": []}},
                    {{"id": "thought_level", "category": "thought_level", "type": "select", "currentValue": "high", "options": []}},
                    {{"id": "mode", "category": "mode", "type": "select", "currentValue": "default", "options": []}}
                ]
            }}
        }})
    elif method == "session/prompt":
        prompt_count += 1
        with open(count_file, "w") as f:
            f.write(f"{{os.getpid()}}:{{prompt_count}}")
        if prompt_count == 1:
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{
                    "sessionId": "ag-handover-session-1",
                    "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "BEFORE_SWAP "}}}}
                }}
            }})
            deadline = time.time() + 10.0
            while not os.path.exists(gate) and time.time() < deadline:
                time.sleep(0.02)
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{
                    "sessionId": "ag-handover-session-1",
                    "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "AFTER_SWAP"}}}}
                }}
            }})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
        else:
            send({{
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {{
                    "sessionId": "ag-handover-session-1",
                    "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": f"TURN2_PID={{os.getpid()}}"}}}}
                }}
            }})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate = gate_path.display().to_string(),
            count = count_path.display().to_string(),
        );
        fs::write(&script_path, script).expect("write handover script");
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
            .expect("chmod handover script");

        let mut steer_before =
            super::steer_hooks::create_antigravity_steer_hook_root().expect("steer root 1");
        steer_before.persist_for_launch();
        let steer_before_path = steer_before.path().to_path_buf();

        let make_run = |run_id: &str, steer_dir: &std::path::Path| {
            let request = LaunchProviderRequest::new(
                "session-handover",
                "antigravity",
                "antigravity",
                "default",
                "gemini-4-carbon",
            )
            .with_working_directory(std::env::temp_dir())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo);
            let mut env = BTreeMap::new();
            env.insert(
                super::ANTIGRAVITY_STEER_HOOK_DIR_ENV.to_string(),
                steer_dir.display().to_string(),
            );
            let launch = ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some(script_path.display().to_string()),
                pty_args: vec!["--add-dir".to_string(), steer_dir.display().to_string()],
                pty_env: env,
                pty_env_remove: Vec::new(),
                working_directory: Some(std::env::temp_dir()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            };
            RuntimeProviderRun::new(run_id, &request, launch)
        };

        let run_id = format!("run-ag-handover-{tag}");
        let run_before = make_run(&run_id, &steer_before_path);
        let mut binding = initialize_antigravity_runtime(&run_before).expect("init before swap");

        // An idle runtime must not be handed over.
        binding.state = match super::hand_over_antigravity_runtime(binding.state) {
            Ok(_) => panic!("idle Antigravity runtime must not hand over"),
            Err(returned) => *returned,
        };

        let turn1 = PromptEnvelope::new("turn one", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run_before, &mut binding.state, &turn1).expect("submit turn 1");

        // Wait until the child has streamed its pre-swap chunk.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pre_swap_output = String::new();
        while Instant::now() < deadline && !pre_swap_output.contains("BEFORE_SWAP") {
            let batch = drain_antigravity_events(&run_before, &mut binding.state, None)
                .expect("drain before swap");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    pre_swap_output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(!batch.prompt_completed, "turn 1 must still be in flight");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            pre_swap_output.contains("BEFORE_SWAP"),
            "expected pre-swap chunk, got: {pre_swap_output:?}"
        );

        let handover = super::hand_over_antigravity_runtime(binding.state)
            .expect("active Antigravity turn must hand over");
        let child_pid = handover.pid();
        let round_tripped: super::AntigravityHandover =
            serde_json::from_slice(&serde_json::to_vec(&handover).expect("serialize handover"))
                .expect("deserialize handover");
        crate::hot_reload::adopt_antigravity_for_tests(&run_id, round_tripped);

        // Next kernel plans a fresh steer dir; adopting must keep the handed-over dir
        // and clean up the unused planned dir.
        let mut planned_steer =
            super::steer_hooks::create_antigravity_steer_hook_root().expect("steer root 2");
        planned_steer.persist_for_launch();
        let planned_steer_path = planned_steer.path().to_path_buf();

        let run_after = make_run(&run_id, &planned_steer_path);
        let mut adopted = initialize_antigravity_runtime(&run_after).expect("adopt after swap");
        assert!(
            !planned_steer_path.exists(),
            "unused newly planned steer dir should be cleaned up on adopt"
        );
        assert!(
            steer_before_path.exists(),
            "handed-over steer dir must stay alive for the adopted child"
        );

        // Recovered prompt dispatch releases the adopted turn without re-sending session/prompt.
        submit_antigravity_prompt(&run_after, &mut adopted.state, &turn1)
            .expect("adopt turn release must succeed");
        fs::write(&gate_path, "go").expect("release gate");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut post_swap_output = String::new();
        let mut completed = false;
        while Instant::now() < deadline && !completed {
            let batch = drain_antigravity_events(&run_after, &mut adopted.state, None)
                .expect("drain after swap");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    post_swap_output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            if batch.prompt_completed {
                assert!(batch.terminal_failure.is_none());
                completed = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(completed, "adopted turn 1 must complete");
        assert!(
            post_swap_output.contains("AFTER_SWAP"),
            "expected post-swap chunk, got: {post_swap_output:?}"
        );
        assert_eq!(
            fs::read_to_string(&count_path).expect("read count"),
            format!("{child_pid}:1"),
            "session/prompt must NOT be re-sent during adoption"
        );

        // Turn 2 runs on the exact same adopted child PID.
        let turn2 = PromptEnvelope::new("turn two", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run_after, &mut adopted.state, &turn2).expect("submit turn 2");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut turn2_output = String::new();
        let mut turn2_done = false;
        while Instant::now() < deadline && !turn2_done {
            let batch = drain_antigravity_events(&run_after, &mut adopted.state, None)
                .expect("drain turn 2");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    turn2_output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            if batch.prompt_completed {
                assert!(batch.terminal_failure.is_none());
                turn2_done = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(turn2_done, "turn 2 on adopted child must complete");
        assert!(
            turn2_output.contains(&format!("TURN2_PID={child_pid}")),
            "turn 2 must run on same child PID {child_pid}, got: {turn2_output:?}"
        );

        drop(adopted);
        let _ = fs::remove_file(&gate_path);
        let _ = fs::remove_file(&count_path);
        let _ = fs::remove_file(&script_path);
        assert!(
            !steer_before_path.exists(),
            "handed-over steer dir must be cleaned up when adopted runtime drops"
        );
    }

    #[test]
    fn row1154_backgrounded_run_command_superseded_by_model_output_clears_active_tools_and_keeps_turn_alive(
    ) {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1154-bg-alive");
        let script = dir.path().join("mock-acp-r1154.py");
        let gate_file = dir.path().join("release.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r1154-sess-1"
gate_path = {gate_path:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_bg_1154", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "sleep 120", "WaitMsBeforeAsync": 500}}}}}}}})
        time.sleep(0.05)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "BG_PROGRESS_OK"}}}}}}}})
        time.sleep(0.05)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_bg_1154", "status": "in_progress", "content": [{{"type": "text", "text": "still running"}}]}} }}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "config_option_update", "configOptions": [{{"id": "mode", "currentValue": "default"}}]}} }}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": " BG_FINISHED_OK"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("RUN_BG_CMD", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        let mut activity = crate::app::ActivePromptState::default();
        let mut saw_output = false;
        let mut saw_trailing_update = false;
        let mut tool_chunk_count = 0usize;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !(saw_output && saw_trailing_update) {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderTool {
                    tool_chunk_count += 1;
                    activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
                    if tool_chunk_count >= 3 {
                        saw_trailing_update = true;
                    }
                } else if chunk.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&chunk.bytes).contains("BG_PROGRESS_OK")
                {
                    saw_output = true;
                }
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            saw_output,
            "must observe assistant output after backgrounded run_command"
        );
        assert!(
            saw_trailing_update,
            "must observe trailing non-terminal tool_call_update"
        );
        assert!(
            binding.state.active_tool_ids.is_empty(),
            "superseded backgrounded run_command must not remain in active_tool_ids: {:?}",
            binding.state.active_tool_ids
        );
        assert_eq!(
            activity.running_tool(),
            None,
            "reconciled superseded run_command must clear ActivePromptState.active_tools so global liveness stays accurate"
        );

        // Metadata-only session/update notifications must NOT set provider_activity.
        let mut meta_batch = crate::provider::ProviderPromptSignalBatch::default();
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-r1154-sess-1",
                    "update": {
                        "sessionUpdate": "config_option_update",
                        "configOptions": [{"id": "mode", "currentValue": "default"}]
                    }
                }
            }),
            None,
            &mut meta_batch,
        )
        .unwrap();
        assert!(
            !meta_batch.provider_activity,
            "metadata-only config_option_update must not mark provider_activity"
        );

        // Quiet turn stays alive until the provider completes it.
        let still_alive =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain alive");
        assert!(
            !still_alive.prompt_completed && still_alive.terminal_failure.is_none(),
            "quiet turn after superseded backgrounded run_command must stay alive"
        );

        fs::write(&gate_file, "go").expect("release gate");
        let mut final_out = String::new();
        let mut done = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    final_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            done && final_out.contains("BG_FINISHED_OK"),
            "got: {final_out}"
        );
        drop(binding);
    }

    #[test]
    fn row1421_backgrounded_run_command_with_nonfinal_stop_keeps_turn_alive_and_rejects_steer_without_killing(
    ) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1421-bg-nonfinal-stop");
        let script = dir.path().join("mock-acp-r1421-bg.py");
        let gate_file = dir.path().join("bg-complete.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r1421-bg-sess-1"
gate_path = {gate_path:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_cargo_1421", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "cargo test", "WaitMsBeforeAsync": 5000}}}}}}}})
        time.sleep(0.05)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "WAITING_ON_CARGO"}}}}}}}})
        time.sleep(0.05)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_cargo_1421", "status": "in_progress", "content": [{{"type": "text", "text": "compiling"}}]}} }}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": " CARGO_DONE_OK"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r1421-bg",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r1421-bg", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let initial_pid = binding.state.child_pid();
        let turn1 = PromptEnvelope::new("RUN_LONG_CARGO", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        let mut activity = crate::app::ActivePromptState::default();
        let mut saw_output = false;
        let mut tool_chunk_count = 0usize;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !(saw_output && tool_chunk_count >= 3) {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderTool {
                    tool_chunk_count += 1;
                    activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
                } else if chunk.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&chunk.bytes).contains("WAITING_ON_CARGO")
                {
                    saw_output = true;
                }
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_output, "must observe assistant text before yield");
        assert!(binding.state.active_tool_ids.is_empty());
        assert_eq!(activity.running_tool(), None);

        // Trailing non-terminal tool_call_update on superseded tool must NOT mark provider_activity.
        let mut trailing_batch = crate::provider::ProviderPromptSignalBatch::default();
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-r1421-bg-sess-1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_cargo_1421",
                        "status": "in_progress",
                        "content": [{"type": "text", "text": "still compiling"}]
                    }
                }
            }),
            None,
            &mut trailing_batch,
        )
        .unwrap();
        assert!(
            !trailing_batch.provider_activity,
            "non-terminal tool_call_update on already-superseded tool must not mark provider_activity"
        );

        // Non-final Stop (fullyIdle=false, continuationActive=true) writes continuation-paused
        // and NOT stop-allowed.
        let mut hook_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn steer hook");
        hook_child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
            )
            .unwrap();
        let out = hook_child.wait_with_output().expect("hook output");
        assert!(out.status.success(), "hook failed: {:?}", out.stderr);
        assert!(!hook_root.join("stop-allowed").exists());
        assert!(hook_root.join("continuation-paused").exists());

        // Row 2987: urgent steer while continuation-paused is queued into `pending/` without
        // clearing `continuation-paused` or arming any turn-killing timer, so the agent receives
        // it at its very next step (`PreInvocation`) when the background command resumes.
        let mut urgent = PromptEnvelope::new(
            "URGENT_STEER_WHILE_WAITING",
            "",
            Vec::new(),
            Default::default(),
        );
        urgent.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &urgent)
            .expect("steer while continuation-paused must enqueue for the agent's next step");
        assert!(
            hook_root.join("continuation-paused").exists(),
            "enqueuing a steer must keep continuation-paused intact while the command runs"
        );

        // Even past 10 minutes after continuation-paused was written (660 s > 600 s), draining
        // must keep the turn alive on the same child without erroring or settling it.
        let status = Command::new("python3")
            .arg("-c")
            .arg("import os, sys, time; p=sys.argv[1]; t=time.time()-660.0; os.utime(p, (t, t))")
            .arg(hook_root.join("continuation-paused"))
            .status()
            .expect("backdate continuation-paused");
        assert!(status.success());

        let still_alive =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain paused");
        assert!(
            !still_alive.prompt_completed && still_alive.terminal_failure.is_none(),
            "long-running background command with continuation-paused must never be killed by a silence timer"
        );
        assert_eq!(binding.state.child_pid(), initial_pid);

        // When the background command finishes and Antigravity resumes with PreInvocation, the
        // hook clears continuation-paused and claims the urgent steer into injectSteps immediately.
        let mut pre_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn PreInvocation hook");
        pre_child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(br#"{"hookEventName":"PreInvocation","invocationNum":1}"#)
            .unwrap();
        let pre_out = pre_child
            .wait_with_output()
            .expect("PreInvocation hook output");
        assert!(
            pre_out.status.success(),
            "PreInvocation hook failed: {:?}",
            pre_out.stderr
        );
        let pre_json: serde_json::Value =
            serde_json::from_slice(&pre_out.stdout).expect("PreInvocation JSON");
        assert_eq!(
            pre_json["injectSteps"][0]["userMessage"], "URGENT_STEER_WHILE_WAITING",
            "PreInvocation after background command must deliver the urgent steer: {pre_json}"
        );
        assert!(
            !hook_root.join("continuation-paused").exists(),
            "PreInvocation must clear continuation-paused"
        );

        // Once the background command finishes, the turn completes cleanly on the same child.
        fs::write(&gate_file, "go").expect("release gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut completion_out = String::new();
        let mut done = false;
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    completion_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            done && completion_out.contains("CARGO_DONE_OK"),
            "got {completion_out:?}"
        );
        assert_eq!(binding.state.child_pid(), initial_pid);
        assert!(!hook_root.join("continuation-paused").exists());
        drop(binding);
    }

    /// Row 2987: an urgent steer enqueued while Antigravity is paused on a background command
    /// (`continuation-paused`) is never dropped or stranded until the turn ends:
    /// 1) if Antigravity resumes with `PreInvocation`, the steer is injected before the next step;
    /// 2) if `session/prompt` finishes directly without another hook, `apply_prompt_response`
    ///    continues the same session with the unclaimed steer.
    #[test]
    fn row2987_urgent_steer_during_continuation_paused_reaches_next_step_or_continues_session() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let dir = crate::test_temp_dir::TestTempDir::new("agy-r2987-paused-steer");
        let script = dir.path().join("mock-acp-r2987.py");
        let gate_file = dir.path().join("cmd-done.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r2987-sess-1"
gate_path = {gate_path:?}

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
        text = " ".join(b.get("text", "") for b in (params.get("prompt") or []) if b.get("type") == "text")
        if "START_BG_TURN" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_bg_2987", "name": "run_command", "status": "in_progress"}}}}}})
            deadline = time.time() + 10.0
            while not os.path.exists(gate_path) and time.time() < deadline:
                time.sleep(0.02)
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "CONTINUED_WITH:" + text}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r2987",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r2987", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("START_BG_TURN", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        // Non-final Stop marks continuation-paused while the background command runs.
        let mut hook_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn Stop hook");
        hook_child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
            )
            .unwrap();
        let stop_out = hook_child.wait_with_output().expect("Stop hook output");
        assert!(stop_out.status.success());
        assert!(hook_root.join("continuation-paused").exists());

        // Steer arrives during continuation-paused and is accepted into pending/.
        let mut urgent =
            PromptEnvelope::new("STOP_PHONE_WORK_NOW", "", Vec::new(), Default::default());
        urgent.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &urgent)
            .expect("urgent steer during continuation-paused must be accepted");

        // Even if the background command finishes and session/prompt returns directly without
        // running PreInvocation, apply_prompt_response immediately continues the session with it.
        fs::write(&gate_file, "go").expect("release gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut out = String::new();
        let mut done = false;
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            done && out.contains("CONTINUED_WITH:STOP_PHONE_WORK_NOW"),
            "unclaimed steer from continuation-paused must still run on the session, got: {out:?}"
        );
        drop(binding);
    }

    #[test]
    fn row1421_zero_text_backgrounded_run_command_with_nonfinal_stop_reconciles_tools_and_keeps_turn_alive(
    ) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1421-zero-text");
        let script = dir.path().join("mock-acp-r1421-zero-text.py");
        let gate_file = dir.path().join("zero-text.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r1421-zero-text-1"
gate_path = {gate_path:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_rsync_1421", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "rsync -a src dst", "WaitMsBeforeAsync": 10000}}}}}}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "RSYNC_DONE_OK"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r1421-zero-text",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r1421-zero-text", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("ZERO_TEXT_RSYNC", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        let mut activity = crate::app::ActivePromptState::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && binding.state.active_tool_ids.is_empty() {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderTool {
                    activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
                }
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding.state.active_tool_ids.contains("call_rsync_1421"));

        // Non-final Stop fires without any preceding agent_message_chunk.
        let mut hook_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn steer hook");
        hook_child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
            )
            .unwrap();
        let out = hook_child.wait_with_output().expect("hook output");
        assert!(out.status.success(), "hook failed: {:?}", out.stderr);

        // continuation-paused reconciles open tools non-fatally and keeps the turn alive.
        let mid = drain_antigravity_events(&run, &mut binding.state, None).expect("drain mid");
        for chunk in &mid.chunks {
            if chunk.kind == TerminalOutputKind::ProviderTool {
                activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
            }
        }
        assert!(
            !mid.prompt_completed && mid.terminal_failure.is_none(),
            "zero-text background command must stay alive without kernel policing"
        );
        assert!(
            binding.state.active_tool_ids.is_empty(),
            "continuation-paused must reconcile open tools even without model text"
        );
        assert_eq!(
            activity.running_tool().map(|(tool, _)| tool),
            Some("run_command".to_string()),
            "continuation-paused must keep the background command visible in running_tool until resumed"
        );

        // Release gate: provider finishes cleanly.
        fs::write(&gate_file, "go").expect("release gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut done = false;
        let mut out_text = String::new();
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                match chunk.kind {
                    TerminalOutputKind::ProviderTool => {
                        activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
                    }
                    TerminalOutputKind::ProviderOutput => {
                        activity.clear_ephemeral_background_tools();
                        out_text.push_str(&String::from_utf8_lossy(&chunk.bytes));
                    }
                    _ => {}
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            activity.running_tool(),
            None,
            "resuming output must clear the ephemeral continuation-paused background tool"
        );
        assert!(
            done && out_text.contains("RSYNC_DONE_OK"),
            "got {out_text:?}"
        );
        drop(binding);
    }

    #[test]
    fn row2252_continuation_paused_background_command_keeps_running_tool_until_resumed() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r2252-cont-paused");
        let script = dir.path().join("mock-acp-r2252.py");
        let gate_file = dir.path().join("build-done.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r2252-sess-1"
gate_path = {gate_path:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_build_2252", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "./build.sh", "WaitMsBeforeAsync": 5000}}}}}}}})
        time.sleep(0.05)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "WAITING_FOR_BUILD"}}}}}}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": " BUILD_DONE"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r2252",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r2252", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("RUN_BUILD_2252", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        let mut activity = crate::app::ActivePromptState::default();
        let mut saw_waiting_text = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !saw_waiting_text {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderTool {
                    activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
                } else if chunk.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&chunk.bytes).contains("WAITING_FOR_BUILD")
                {
                    activity.clear_ephemeral_background_tools();
                    saw_waiting_text = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_waiting_text);
        assert_eq!(
            activity.running_tool(),
            None,
            "before continuation-paused, reconciled tool stays closed so real LLM hangs stall"
        );

        let run_hook = |payload: &[u8]| {
            let mut hook_child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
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
            assert!(out.status.success(), "hook failed: {:?}", out.stderr);
        };
        run_hook(
            br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
        );
        assert!(hook_root.join("continuation-paused").exists());

        let paused_batch =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain paused");
        assert!(!paused_batch.prompt_completed && paused_batch.terminal_failure.is_none());
        for chunk in &paused_batch.chunks {
            if chunk.kind == TerminalOutputKind::ProviderTool {
                activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
            }
        }
        let running = activity
            .running_tool()
            .expect("continuation-paused after run_command must keep running_tool active");
        assert_eq!(running.0, "run_command");
        let tool_started = binding
            .state
            .tool_calls
            .get("call_build_2252")
            .expect("recorded tool")
            .started_at_ms;
        assert_eq!(running.1, tool_started);

        // A second poll while still paused emits no duplicate tool chunk.
        let second_poll =
            drain_antigravity_events(&run, &mut binding.state, None).expect("second paused poll");
        assert!(
            second_poll.chunks.is_empty(),
            "continuation-paused must not re-emit tool chunks on every poll"
        );

        // Once PreInvocation fires (background command finished and model resumes), the pause ends
        // and the ephemeral background tool closes so a subsequent LLM stall is not masked.
        run_hook(br#"{"hookEventName":"PreInvocation"}"#);
        assert!(!hook_root.join("continuation-paused").exists());
        let resumed_batch =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain resumed");
        for chunk in &resumed_batch.chunks {
            if chunk.kind == TerminalOutputKind::ProviderTool {
                activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
            }
        }
        assert_eq!(
            activity.running_tool(),
            None,
            "leaving continuation-paused must close the background tool wait"
        );

        fs::write(&gate_file, "go").expect("release gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut done = false;
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.prompt_completed {
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done);
        drop(binding);
    }

    #[test]
    fn row1421_provider_process_exit_mid_turn_settles_with_definitive_outcome_and_resumes() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1421-process-exit");
        let script = dir.path().join("mock-acp-r1421-exit.py");
        let trace_file = dir.path().join("trace.jsonl");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys

TRACE = {trace:?}
session_id = "ag-r1421-exit-sess-1"

def log(event):
    with open(TRACE, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(event) + "\n")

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
        log({{"method": method, "sessionId": params.get("sessionId")}})
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        text = " ".join(b.get("text", "") for b in (params.get("prompt") or []) if b.get("type") == "text")
        if "CRASH_MID_TURN" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "BEFORE_EXIT"}}}}}}}})
            sys.stdout.flush()
            os._exit(1)
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "RESUMED_AFTER_EXIT_OK"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            trace = trace_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let first_pid = binding.state.child_pid();

        let turn1 = PromptEnvelope::new("CRASH_MID_TURN", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut settled = None;
        while Instant::now() < deadline {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.prompt_completed {
                settled = Some(batch);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let settled = settled.expect("provider process exit mid-turn must settle promptly");
        assert!(
            settled.terminal_failure.is_some(),
            "provider process exit mid-turn must report terminal_failure"
        );
        let outcome = settled
            .turn_outcome
            .as_ref()
            .expect("provider process exit mid-turn must carry a definitive TurnOutcome");
        assert!(
            matches!(
                outcome.kind,
                crate::provider::TurnOutcomeKind::ProviderCrashed
                    | crate::provider::TurnOutcomeKind::StreamEnded
            ) && outcome.retryable,
            "unexpected turn outcome on mid-turn exit: {outcome:?}"
        );
        assert_eq!(
            settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-r1421-exit-sess-1"),
            "session_id must be preserved for follow-up resume"
        );

        // Next prompt restarts a fresh child, resumes the preserved session, and finishes cleanly.
        let turn2 = PromptEnvelope::new("FOLLOW_UP_AFTER_EXIT", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn2).expect("submit turn 2");
        assert_ne!(binding.state.child_pid(), first_pid);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut out = String::new();
        let mut done = false;
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(batch.terminal_failure.is_none());
            if batch.prompt_completed {
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done && out.contains("RESUMED_AFTER_EXIT_OK"), "got: {out}");
        let trace = fs::read_to_string(&trace_file).expect("read trace");
        assert!(
            trace.contains(r#""method": "session/resume", "sessionId": "ag-r1421-exit-sess-1""#),
            "follow-up turn must resume preserved session_id: {trace}"
        );
        drop(binding);
    }

    // Row 1021: an Antigravity closing summary emitted after tool calls must have a distinct
    // merge_key from earlier pre-tool text so the agent pane does not fold the closing summary
    // back above the tool calls, while usage_update mid-reply keeps the closing summary whole.
    #[test]
    fn row1021_antigravity_closing_summary_after_tools_keeps_separate_merge_key() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1021-summary");
        let script = dir.path().join("mock-acp-r1021.py");
        let body = r#"#!/usr/bin/env python3
import json, sys

session_id = "ag-r1021-sess-1"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Planning step."}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Checking files first."}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_r1021_1", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "echo ok"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_r1021_1", "status": "completed", "content": {"type": "text", "text": "ok"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Summarizing result."}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Closing summary: "}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 250, "size": 200000}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "all checks passed."}}}})
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new(
            "run check and summarize",
            "",
            Vec::new(),
            Default::default(),
        );
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut chunks = Vec::new();
        let mut completed = false;
        while Instant::now() < deadline && !completed {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            chunks.extend(batch.chunks);
            if batch.prompt_completed {
                completed = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(completed, "turn should complete");

        let outputs: Vec<(String, String)> = chunks
            .iter()
            .filter(|chunk| chunk.kind == TerminalOutputKind::ProviderOutput)
            .map(|chunk| {
                (
                    chunk.merge_key.clone().unwrap_or_default(),
                    String::from_utf8_lossy(&chunk.bytes).to_string(),
                )
            })
            .collect();
        assert_eq!(
            outputs.len(),
            3,
            "expected pre-tool + 2 closing chunks: {outputs:?}"
        );
        assert_ne!(
            outputs[0].0, outputs[1].0,
            "closing summary after tool call must not share merge_key with pre-tool commentary: {outputs:?}"
        );
        assert_eq!(
            outputs[1].0, outputs[2].0,
            "consecutive closing summary chunks across usage_update must keep one merge_key: {outputs:?}"
        );

        let thoughts: Vec<String> = chunks
            .iter()
            .filter(|chunk| chunk.kind == TerminalOutputKind::ProviderReasoning)
            .map(|chunk| chunk.merge_key.clone().unwrap_or_default())
            .collect();
        assert_eq!(thoughts.len(), 2, "expected 2 thought blocks: {thoughts:?}");
        assert_ne!(
            thoughts[0], thoughts[1],
            "reasoning after tool calls must not merge into pre-tool reasoning: {thoughts:?}"
        );

        assert_eq!(
            chunks.last().map(|chunk| &chunk.kind),
            Some(&TerminalOutputKind::ProviderOutput),
            "closing summary must be the final chunk of the turn"
        );
    }

    // Row 1154: when Antigravity emits an out-of-quota error banner and then withholds the
    // session/prompt response (hitting idle Stop or silent stall even across unchanged
    // usage_update heartbeats), the turn must fail definitively with UsageLimit and its reset
    // time — never complete as success, never fail as generic StreamEnded, and never stay Working.
    #[test]
    fn row1154_quota_banner_idle_stop_and_unchanged_usage_stall_fail_with_usage_limit() {
        use crate::provider::{TurnOutcome, TurnOutcomeKind};

        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1154-quota");
        let script = dir.path().join("mock-acp-r1154.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1154-sess-1"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if isinstance(b, dict))
        if "QUOTA_IDLE_HANG" in text:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h28m12s.\n"}}}})
            time.sleep(30)
        elif "QUOTA_STALL_WITH_USAGE" in text:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 500, "size": 200000}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h28m12s.\n"}}}})
            # Repeated unchanged usage_update ticks while hung must not reset the stall watchdog.
            for _ in range(10):
                time.sleep(0.05)
                send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "usage_update", "used": 500, "size": 200000}}})
            time.sleep(30)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        // Case 1: quota banner followed by idle Stop hook without session/prompt response.
        let run1 = mock_run(&script, "", None);
        let mut binding1 = initialize_antigravity_runtime(&run1).expect("init 1");
        let hook_dir = dir.path().join("hooks-1");
        fs::create_dir_all(&hook_dir).expect("mkdir hooks");
        binding1.state.steer_channel = Some(super::steer_hooks::AntigravitySteerChannel::adopt(
            run1.id(),
            hook_dir.clone(),
            1,
        ));
        submit_antigravity_prompt(
            &run1,
            &mut binding1.state,
            &PromptEnvelope::new("QUOTA_IDLE_HANG", "", Vec::new(), Default::default()),
        )
        .expect("submit 1");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && binding1.state.turn_error_banner.is_none() {
            let batch = drain_antigravity_events(&run1, &mut binding1.state, None).expect("drain");
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding1.state.turn_error_banner.is_some());
        // Simulate final idle Stop marker older than idle settle grace.
        let stop_marker = hook_dir.join("stop-allowed");
        fs::write(&stop_marker, "1").expect("write stop-allowed");
        std::thread::sleep(Duration::from_secs(6));
        let settled1 =
            drain_antigravity_events(&run1, &mut binding1.state, None).expect("drain idle settle");
        assert!(
            settled1.prompt_completed,
            "idle Stop after quota banner must settle"
        );
        let failure1 = settled1
            .terminal_failure
            .as_deref()
            .expect("idle Stop after quota banner must fail, not complete as success");
        let outcome1 = settled1
            .turn_outcome
            .unwrap_or_else(|| TurnOutcome::classify("antigravity", failure1));
        assert_eq!(outcome1.kind, TurnOutcomeKind::UsageLimit, "{outcome1:?}");
        assert!(!outcome1.retryable, "{outcome1:?}");
        assert!(
            crate::provider::usage_limit_reset_at_ms(&outcome1.reason, 1_794_754_740_000).is_some(),
            "reset time must be preserved: {}",
            outcome1.reason
        );

        // Case 2: quota banner + repeated unchanged usage_update heartbeats (o#2562 removed the
        // silent turn watchdog, so verify unchanged usage_update does not clear turn_error_banner
        // and idle Stop still settles with UsageLimit + reset time preserved).
        let run2 = mock_run(&script, "", None);
        let mut binding2 = initialize_antigravity_runtime(&run2).expect("init 2");
        let hook_dir2 = dir.path().join("hooks-2");
        fs::create_dir_all(&hook_dir2).expect("mkdir hooks-2");
        binding2.state.steer_channel = Some(super::steer_hooks::AntigravitySteerChannel::adopt(
            run2.id(),
            hook_dir2.clone(),
            2,
        ));
        submit_antigravity_prompt(
            &run2,
            &mut binding2.state,
            &PromptEnvelope::new("QUOTA_STALL_WITH_USAGE", "", Vec::new(), Default::default()),
        )
        .expect("submit 2");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && binding2.state.turn_error_banner.is_none() {
            let batch = drain_antigravity_events(&run2, &mut binding2.state, None).expect("drain");
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding2.state.turn_error_banner.is_some());
        std::thread::sleep(Duration::from_millis(150));
        let mid_batch =
            drain_antigravity_events(&run2, &mut binding2.state, None).expect("drain usage");
        assert!(!mid_batch.prompt_completed);
        assert!(
            binding2.state.turn_error_banner.is_some(),
            "repeated unchanged usage_update must not clear an out-of-quota error banner"
        );
        fs::write(hook_dir2.join("stop-allowed"), "1").expect("write stop-allowed 2");
        std::thread::sleep(Duration::from_secs(6));
        let settled2 =
            drain_antigravity_events(&run2, &mut binding2.state, None).expect("drain settle");
        assert!(
            settled2.prompt_completed,
            "idle Stop after quota banner with repeated usage_update frames must settle"
        );
        let failure2 = settled2
            .terminal_failure
            .as_deref()
            .expect("quota turn must report terminal_failure");
        let outcome2 = settled2
            .turn_outcome
            .unwrap_or_else(|| TurnOutcome::classify("antigravity", failure2));
        assert_eq!(outcome2.kind, TurnOutcomeKind::UsageLimit, "{outcome2:?}");
        assert!(!outcome2.retryable, "{outcome2:?}");
        assert!(
            crate::provider::usage_limit_reset_at_ms(&outcome2.reason, 1_794_754_740_000).is_some(),
            "reset time must be preserved: {}",
            outcome2.reason
        );
    }

    /// Row 1601: on `8a29629bcc5` (after W34 10-o2562 removed the 120 s silence watchdog),
    /// an Antigravity turn waiting on a background command past 120 s of silence (tested with
    /// a backdated clock and zero real waiting) is not cut and completes normally.
    #[test]
    fn row1601_antigravity_turn_with_background_command_and_silence_over_120s_completes_normally() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        use std::time::SystemTime;

        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1601-bg-over-120s");
        let script = dir.path().join("mock-acp-r1601-bg.py");
        let gate_file = dir.path().join("bg-complete.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r1601-bg-sess-1"
gate_path = {gate_path:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_bg_1601", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "cargo test --lib", "WaitMsBeforeAsync": 5000}}}}}}}})
        time.sleep(0.03)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "WAITING_ON_BACKGROUND_CMD"}}}}}}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": " BACKGROUND_CMD_FINISHED_OK"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r1601-bg",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r1601-bg", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let initial_pid = binding.state.child_pid();
        let turn1 = PromptEnvelope::new("RUN_BG_BUILD", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        // Wait for the backgrounded tool_call + status text before silence begins.
        let mut saw_status = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !saw_status {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&chunk.bytes).contains("WAITING_ON_BACKGROUND_CMD")
                {
                    saw_status = true;
                }
            }
            assert!(!batch.prompt_completed);
            assert!(batch.terminal_failure.is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_status, "must observe status text before pausing");
        assert!(binding.state.active_tool_ids.is_empty());

        // Fire the real non-final Stop hook (`fullyIdle: false, continuationActive: true`)
        // exactly as Antigravity does while waiting on a background command, then backdate
        // its marker by 180 s (> 120 s) so no real wall-clock wait is needed.
        let mut hook_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn steer hook");
        hook_child
            .stdin
            .take()
            .unwrap()
            .write_all(
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
            )
            .expect("write hook stdin");
        let hook_out = hook_child.wait_with_output().expect("wait hook");
        assert!(
            hook_out.status.success(),
            "non-final Stop hook must succeed: {}",
            String::from_utf8_lossy(&hook_out.stderr)
        );

        let paused_path = hook_root.join("continuation-paused");
        assert!(
            paused_path.exists(),
            "continuation-paused marker must exist"
        );
        let backdated = SystemTime::now()
            .checked_sub(Duration::from_secs(180))
            .expect("backdate 180s");
        fs::OpenOptions::new()
            .write(true)
            .open(&paused_path)
            .expect("open continuation-paused")
            .set_modified(backdated)
            .expect("backdate continuation-paused mtime");

        let paused_age = binding
            .state
            .steer_channel
            .as_ref()
            .and_then(|channel| channel.continuation_paused_age())
            .expect("continuation_paused_age must be present");
        assert!(
            paused_age >= Duration::from_secs(120),
            "test clock must exceed the old 120 s silence limit: {paused_age:?}"
        );

        // Drain repeatedly past the 120 s silence point: the live connected turn must stay alive.
        for _ in 0..5 {
            let quiet = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                !quiet.prompt_completed,
                "live Antigravity turn waiting on a background command past 120 s must not be cut"
            );
            assert!(quiet.terminal_failure.is_none());
            assert!(quiet.turn_outcome.is_none());
            assert_eq!(binding.state.child_pid(), initial_pid);
        }

        // Release the background command and confirm the same turn completes normally.
        fs::write(&gate_file, "done").expect("write gate");
        let mut final_output = String::new();
        let mut completed = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !completed {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    final_output.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            assert!(
                batch.terminal_failure.is_none(),
                "unexpected failure when finishing after long silence: {:?}",
                batch.terminal_failure
            );
            completed = batch.prompt_completed;
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            completed,
            "turn must complete normally after background command ends"
        );
        assert!(
            final_output.contains("BACKGROUND_CMD_FINISHED_OK"),
            "expected final completion output, got: {final_output:?}"
        );
    }

    #[test]
    fn row3051_schedule_bounce_cancels_native_timer_and_completes_cleanly() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let dir = crate::test_temp_dir::TestTempDir::new("row3051-bounce-cancel");
        let script = dir.path().join("mock-acp-bounce-cancel.py");
        let gate_file = dir.path().join("bounce.gate");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

session_id = "ag-r3051-bounce-1"
gate_path = {gate_path:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_sched_bc", "name": "schedule", "status": "in_progress", "args": {{"DurationSeconds": 600, "Prompt": "check soon"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_bc", "status": "completed", "rawOutput": {{"taskId": "sched-bc-1"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "BEFORE_BOUNCE"}}}}}}}})
        deadline = time.time() + 10.0
        while not os.path.exists(gate_path) and time.time() < deadline:
            time.sleep(0.02)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_kill_bc", "name": "manage_task", "status": "in_progress", "args": {{"Action": "kill", "TaskId": "sched-bc-1"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_kill_bc", "status": "completed", "rawOutput": {{"killed": True}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": " CANCELLED_CLEANLY"}}}}}}}})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate_path = gate_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r3051-bc",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r3051-bc", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let initial_pid = binding.state.child_pid();
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("BEFORE_BOUNCE")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw);
        assert_eq!(binding.state.active_schedule_calls.len(), 1);

        let mut hook_child = Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn hook");
        hook_child
            .stdin
            .take()
            .unwrap()
            .write_all(
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
            )
            .unwrap();
        let out = hook_child.wait_with_output().expect("wait hook");
        assert!(out.status.success());
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json decision");
        assert_eq!(parsed["decision"], "continue");

        // Model reacts to bounce by cancelling native timer and finishing cleanly.
        fs::write(&gate_file, "go").expect("release");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut done = false;
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(batch.terminal_failure.is_none());
            done = batch.prompt_completed;
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done);
        assert_eq!(
            binding.state.child_pid(),
            initial_pid,
            "clean completion after bounce must not retire ACP child"
        );
        assert!(super::take_handed_over_timers(run.id()).is_empty());
    }

    #[test]
    fn row3051_cron_schedule_handover_preserves_interval_and_prompt() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let dir = crate::test_temp_dir::TestTempDir::new("row3051-cron");
        let script = dir.path().join("mock-acp-cron.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r3051-cron-1"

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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cron_1", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "*/5 * * * *", "Prompt": "five minute heartbeat"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_cron_1", "status": "completed", "rawOutput": {"taskId": "cron-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "CRON_PARKED"}}}})
        time.sleep(30.0)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r3051-cron",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let run = RuntimeProviderRun::new("run-r3051-cron", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("CRON_PARKED")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw);

        for _ in 0..2 {
            let mut hook_child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn hook");
            hook_child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
                )
                .unwrap();
            assert!(hook_child.wait_with_output().unwrap().status.success());
        }

        let settle = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(settle.prompt_completed);
        let handed = super::take_handed_over_timers(run.id());
        assert_eq!(handed.len(), 1);
        assert_eq!(handed[0].label, "five minute heartbeat");
        assert_eq!(handed[0].prompt, "five minute heartbeat");
        match &handed[0].spec {
            super::AntigravityScheduleSpec::Cron {
                expression,
                timezone,
                max_iterations,
                is_daemon,
            } => {
                assert_eq!(expression, "0 */5 * * * *");
                assert!(!timezone.is_empty());
                assert_eq!(*max_iterations, None);
                assert!(!is_daemon);
            }
            other => panic!("expected Cron spec, got {other:?}"),
        }
    }

    #[test]
    fn row3051_urgent_steer_dekker_race_both_orders_and_unclaimed_resume() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let run_hook = |hook_root: &std::path::Path, payload: &[u8]| -> serde_json::Value {
            let mut hook_child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn hook");
            hook_child.stdin.take().unwrap().write_all(payload).unwrap();
            let out = hook_child.wait_with_output().expect("hook output");
            assert!(out.status.success());
            serde_json::from_slice(&out.stdout).expect("hook json")
        };

        let spawn_schedule_run = |name: &str| {
            let dir = crate::test_temp_dir::TestTempDir::new(name);
            let script = dir.path().join(format!("mock-{name}.py"));
            let trace = dir.path().join("trace.jsonl");
            let body = format!(
                r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-{name}-1"
trace_path = {trace:?}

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
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if b.get("type") == "text")
        with open(trace_path, "a") as tf:
            tf.write(json.dumps({{"prompt": text}}) + "\n")
        if "START" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_s1", "name": "schedule", "status": "in_progress", "args": {{"DurationSeconds": 600, "Prompt": "wait"}}}}}}}})
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_s1", "status": "completed", "rawOutput": {{"taskId": "s1"}}}}}}}})
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "READY"}}}}}}}})
            time.sleep(30.0)
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "DELIVERED:" + text}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
                trace = trace.display().to_string(),
            );
            fs::write(&script, body).expect("write mock script");
            #[cfg(unix)]
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
            let request = LaunchProviderRequest::new(
                format!("session-{name}"),
                "antigravity",
                "antigravity",
                "default",
                "",
            )
            .with_working_directory(dir.path().to_path_buf())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo);
            let mut launch = ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some(script.display().to_string()),
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(dir.path().to_path_buf()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            };
            let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
                .expect("attach steer hooks")
                .expect("hook root");
            let hook_root = hook_guard.path().to_path_buf();
            hook_guard.persist_for_launch();
            let run = RuntimeProviderRun::new(format!("run-{name}"), &request, launch);
            let mut binding = initialize_antigravity_runtime(&run).expect("init");
            let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
            submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut saw = false;
            while Instant::now() < deadline && !saw {
                let batch =
                    drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
                if batch.chunks.iter().any(|c| {
                    c.kind == TerminalOutputKind::ProviderOutput
                        && String::from_utf8_lossy(&c.bytes).contains("READY")
                }) {
                    saw = true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(saw);
            // Consume the 1-bounce so the next non-final Stop publishes continuation-paused.
            let _ = run_hook(
                &hook_root,
                br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
            );
            (dir, trace, hook_root, run, binding)
        };

        // Order A: steer writes pending/ first, then concurrent Stop publishes
        // `continuation-paused` without claiming (e.g. canContinue=false or post-claim) right
        // before enqueue_steer's post-write Dekker check -> steer retracts and returns
        // SteeredTurnEnded.steer_not_submitted(true) so caller starts a fresh turn.
        {
            let (_dir, _trace, hook_root, run, mut binding) = spawn_schedule_run("r3051-race-a");
            let hook_root_for_race = hook_root.clone();
            super::AFTER_STEER_PUBLISH_BEFORE_FENCE.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    let decision = run_hook(
                        &hook_root_for_race,
                        br#"{"hookEventName":"Stop","terminationReason":"MAX_TURNS","fullyIdle":false,"continuationActive":true}"#,
                    );
                    assert_eq!(decision["decision"], "allow");
                }));
            });
            let mut urgent =
                PromptEnvelope::new("URGENT_ORDER_A", "", Vec::new(), Default::default());
            urgent.steering = true;
            let err = submit_antigravity_prompt(&run, &mut binding.state, &urgent)
                .expect_err("race Order A must retract pending steer and refuse submission");
            assert!(
                err.steer_was_refused(),
                "must be steer_not_submitted: {err}"
            );
            assert!(
                err.steered_turn_ended(),
                "must report SteeredTurnEnded: {err}"
            );
            let remaining: Vec<_> = fs::read_dir(hook_root.join("pending"))
                .unwrap()
                .flatten()
                .collect();
            assert!(
                remaining.is_empty(),
                "retracted steer file must not linger in pending/: {remaining:?}"
            );
        }

        // Order B: steer writes pending/ first, then concurrent Stop (canContinue=true) runs
        // before enqueue_steer's post-write Dekker check, claims the file, clears
        // continuation-paused, and returns decision:"continue" -> enqueue_steer returns Ok(())
        // because the running program genuinely received the urgent message.
        {
            let (_dir, _trace, hook_root, run, mut binding) = spawn_schedule_run("r3051-race-b");
            let hook_root_for_race = hook_root.clone();
            let hook_decision = std::sync::Arc::new(std::sync::Mutex::new(None));
            let hook_decision_capture = hook_decision.clone();
            super::AFTER_STEER_PUBLISH_BEFORE_FENCE.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    let decision = run_hook(
                        &hook_root_for_race,
                        br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
                    );
                    *hook_decision_capture.lock().unwrap() = Some(decision);
                }));
            });
            let mut urgent =
                PromptEnvelope::new("URGENT_ORDER_B", "", Vec::new(), Default::default());
            urgent.steering = true;
            submit_antigravity_prompt(&run, &mut binding.state, &urgent)
                .expect("race Order B: Stop claimed the steer so Ok(()) is accurate");
            let decision = hook_decision
                .lock()
                .unwrap()
                .clone()
                .expect("Stop hook ran during Dekker window");
            assert_eq!(decision["decision"], "continue");
            assert!(
                decision["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("URGENT_ORDER_B"),
                "Stop hook must inject URGENT_ORDER_B into running turn: {decision}"
            );
        }

        // Defense-in-depth: if an unclaimed steer is ever present in pending/ when
        // settle_schedule_paused_antigravity_turn runs, it hands over active schedule timers
        // BEFORE restarting the ACP child to deliver the steer so neither the steer nor any
        // armed timer/cron is lost.
        {
            let (_dir, trace, hook_root, run, mut binding) = spawn_schedule_run("r3051-race-c");
            fs::write(hook_root.join("continuation-paused"), b"1").unwrap();
            fs::write(
                hook_root.join("pending").join("00000000000000000099.json"),
                serde_json::to_vec(&serde_json::json!({
                    "userMessage": "URGENT_UNCLAIMED_RECOVERY",
                    "systemMessage": null,
                }))
                .unwrap(),
            )
            .unwrap();
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                !batch.prompt_completed,
                "turn must continue on resumed ACP child to deliver unclaimed steer"
            );
            assert!(
                batch.notices.is_empty(),
                "delivered steer must not emit undelivered notice: {:?}",
                batch.notices
            );
            let handed = super::take_handed_over_timers(run.id());
            assert_eq!(
                handed.len(),
                1,
                "active schedule timer must be handed over before restarting ACP child: {handed:?}"
            );
            assert_eq!(handed[0].prompt, "wait");
            assert_eq!(handed[0].label, "wait");
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut delivered = false;
            while Instant::now() < deadline && !delivered {
                let next =
                    drain_antigravity_events(&run, &mut binding.state, None).expect("drain next");
                if next.chunks.iter().any(|c| {
                    c.kind == TerminalOutputKind::ProviderOutput
                        && String::from_utf8_lossy(&c.bytes)
                            .contains("DELIVERED:URGENT_UNCLAIMED_RECOVERY")
                }) {
                    delivered = true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                delivered,
                "resumed ACP child must execute the unclaimed steer"
            );
            let recorded = fs::read_to_string(&trace).unwrap_or_default();
            assert!(
                recorded.contains("URGENT_UNCLAIMED_RECOVERY"),
                "trace must show resumed session/prompt received steer: {recorded}"
            );
        }
    }

    #[test]
    fn row3051_schedule_handover_preserves_full_prompt_past_4096_chars() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let dir = crate::test_temp_dir::TestTempDir::new("r3051-long-prompt");
        let script = dir.path().join("mock-long-prompt.py");
        let long_one_shot = format!("{}ONE_SHOT_END_SENTINEL", "a".repeat(5_000));
        let long_cron = format!("{}CRON_END_SENTINEL", "b".repeat(5_000));
        let body = format!(
            r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-long-prompt-1"
long_one_shot = {long_one_shot:?}
long_cron = {long_cron:?}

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
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_long_oneshot", "name": "schedule", "status": "in_progress", "args": {{"DurationSeconds": 600, "Prompt": long_one_shot}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_long_oneshot", "status": "completed", "rawOutput": {{"taskId": "long-1"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_long_cron", "name": "schedule", "status": "in_progress", "args": {{"CronExpression": "50 * * * *", "Prompt": long_cron}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_long_cron", "status": "completed", "rawOutput": {{"taskId": "long-2"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "LONG_READY"}}}}}}}})
        time.sleep(30.0)
"#
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        let request = LaunchProviderRequest::new(
            "session-r3051-long-prompt",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();
        let run = RuntimeProviderRun::new("run-r3051-long-prompt", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("LONG_READY")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw);

        for _ in 0..2 {
            let mut hook_child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn hook");
            hook_child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
                )
                .unwrap();
            assert!(hook_child.wait_with_output().unwrap().status.success());
        }

        let settle = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(settle.prompt_completed);
        let handed = super::take_handed_over_timers(run.id());
        assert_eq!(handed.len(), 2);
        assert_eq!(
            handed[0].prompt, long_one_shot,
            "one-shot timer prompt must not be truncated at 4096 chars"
        );
        assert!(handed[0].label.chars().count() <= 160);
        assert_eq!(
            handed[1].prompt, long_cron,
            "repeating cron prompt must not be truncated at 4096 chars"
        );
        assert!(handed[1].label.chars().count() <= 160);
    }

    #[test]
    fn row3051_background_work_pruning_unmarked_subagents_and_yield_bounce_wording() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};

        let run_hook = |hook_root: &std::path::Path| -> serde_json::Value {
            let mut hook_child = Command::new("node")
                .arg("./chariox-steer-hook.mjs")
                .current_dir(hook_root.join(".agents"))
                .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, hook_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn hook");
            hook_child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    br#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"continuationActive":true}"#,
                )
                .unwrap();
            let out = hook_child.wait_with_output().expect("hook output");
            assert!(out.status.success());
            serde_json::from_slice(&out.stdout).expect("hook json")
        };

        let run_script = |name: &str, prompt_body: &str| {
            let dir = crate::test_temp_dir::TestTempDir::new(name);
            let script = dir.path().join(format!("mock-{name}.py"));
            let body = format!(
                r#"#!/usr/bin/env python3
import json, sys, time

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
{prompt_body}
"#,
            );
            fs::write(&script, body).expect("write mock script");
            #[cfg(unix)]
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
            let request = LaunchProviderRequest::new(
                format!("session-{name}"),
                "antigravity",
                "antigravity",
                "default",
                "",
            )
            .with_working_directory(dir.path().to_path_buf())
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo);
            let mut launch = ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "antigravity:acp".to_string(),
                pty_target: None,
                pty_program: Some(script.display().to_string()),
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(dir.path().to_path_buf()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            };
            let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
                .expect("attach steer hooks")
                .expect("hook root");
            let hook_root = hook_guard.path().to_path_buf();
            hook_guard.persist_for_launch();
            let run = RuntimeProviderRun::new(format!("run-{name}"), &request, launch);
            let mut binding = initialize_antigravity_runtime(&run).expect("init");
            let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
            submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut saw = false;
            while Instant::now() < deadline && !saw {
                let batch =
                    drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
                if batch.chunks.iter().any(|c| {
                    c.kind == TerminalOutputKind::ProviderOutput
                        && String::from_utf8_lossy(&c.bytes).contains("DONE_SETUP")
                }) {
                    saw = true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(saw);
            (dir, hook_root, run, binding)
        };

        // (a) Background run_command killed via manage_task leaves active_real_background_tools,
        // so a later schedule call in the same turn hands over cleanly.
        {
            let (_dir, hook_root, run, mut binding) = run_script(
                "r3051-bg-killed",
                r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cmd_1", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "sleep 60"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_cmd_1", "status": "completed", "rawOutput": "Tool is running as a background task with task id: bg-task-42"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_kill_1", "name": "manage_task", "status": "in_progress", "args": {"Action": "kill", "TaskId": "bg-task-42"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_kill_1", "status": "completed", "rawOutput": "Task killed"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_after", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 120, "Prompt": "after bg kill"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_after", "status": "completed", "rawOutput": {"taskId": "sched-after"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "DONE_SETUP"}}}})
        time.sleep(30.0)"#,
            );
            assert!(
                !super::events::has_active_real_background_work(&binding.state),
                "killed background command must leave active_real_background_tools"
            );
            assert_eq!(run_hook(&hook_root)["decision"], "continue");
            assert_eq!(run_hook(&hook_root)["decision"], "allow");
            let settle = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                settle.prompt_completed,
                "schedule after bg kill must hand over"
            );
            let handed = super::take_handed_over_timers(run.id());
            assert_eq!(handed.len(), 1);
            assert_eq!(handed[0].prompt, "after bg kill");
        }

        // (b) run_workflow with WaitMsBeforeAsync > 0 and NO background mark in output still
        // counts as real background work beside a schedule call -> program is NOT ended.
        {
            let (_dir, hook_root, run, mut binding) = run_script(
                "r3051-unmarked-wf",
                r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_wf_1", "name": "run_workflow", "status": "in_progress", "args": {"WaitMsBeforeAsync": 5000, "Description": "fan out"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_wf_1", "status": "completed", "rawOutput": {"workflowId": "wf-99"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_sched_wf", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 120, "Prompt": "check wf"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_wf", "status": "completed", "rawOutput": {"taskId": "sched-wf"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "DONE_SETUP"}}}})
        time.sleep(30.0)"#,
            );
            assert!(
                super::events::has_active_real_background_work(&binding.state),
                "unmarked run_workflow must count as active real background work"
            );
            assert_eq!(run_hook(&hook_root)["decision"], "allow");
            let drain = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                !drain.prompt_completed,
                "program must NOT be ended while run_workflow is active beside schedule"
            );
        }

        // (c) yield_requested with NO schedule call active uses yield-specific bounce wording
        // (does not tell the agent to cancel a native timer with manage_task).
        {
            let (_dir, hook_root, run, mut binding) = run_script(
                "r3051-yield-wording",
                r#"        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "DONE_SETUP"}}}})
        time.sleep(30.0)"#,
            );
            super::note_antigravity_yield_requested(run.id());
            let bounce = run_hook(&hook_root);
            assert_eq!(bounce["decision"], "continue");
            let reason = bounce["reason"].as_str().unwrap_or_default();
            assert!(
                reason.contains("chariox.events.yield"),
                "yield-only bounce must mention chariox.events.yield: {reason}"
            );
            assert!(
                !reason.contains("manage_task"),
                "yield-only bounce must not mention cancelling a native timer with manage_task: {reason}"
            );
            let _ = &mut binding;
        }
    }

    /// Review finding 3 (Row 3051): `task_status_output_is_terminal` must read only the structured
    /// status field or top-level `Status:` header line, never log lines inside `Log output:`.
    /// Includes real recorded Antigravity `manage_task` status outputs (`RUNNING`, `DONE`, `CANCELED`).
    #[test]
    fn row3051_review_point3_manage_task_status_log_words_do_not_drop_live_background_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("mock-antigravity-r3051-p3.py");
        let real_running_status = concat!(
            "Task: 749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821\n",
            "Status: RUNNING\n",
            "Log: file:///tmp/task-5821.log\n",
            "Log output:\n",
            "worker exited with code 1, restarting; status: failed; not running\n\n",
            "Last progress: 7s ago\n"
        );
        let real_done_status = concat!(
            "Task: 749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5812\n",
            "Status: DONE\n",
            "Log: file:///tmp/task-5812.log\n",
            "Log output:\n",
            "worker exited with code 1, restarting; status: failed; not running\n",
            "done\n\n",
            "Last progress: 2s ago\n"
        );
        let real_canceled_status = concat!(
            "Task: 749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821\n",
            "Status: CANCELED\n",
            "Log: file:///tmp/task-5821.log\n",
            "Log output:\n",
            "worker exited with code 1, restarting; status: failed; not running\n\n",
            "Last progress: 18s ago\n"
        );
        let body = format!(
            r#"#!/usr/bin/env python3
import json, sys, time
session_id = "ag-p3-session"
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
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": []}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_cmd_live", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "cargo test"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_cmd_live", "status": "completed", "rawOutput": "Tool is running as a background task with task id: 749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821"}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_sched_p3", "name": "schedule", "status": "in_progress", "args": {{"DurationSeconds": 120, "Prompt": "check live build"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_sched_p3", "status": "completed", "rawOutput": {{"taskId": "sched-p3"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_status_live", "name": "manage_task", "status": "in_progress", "args": {{"Action": "status", "TaskId": "749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821"}}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_status_live", "status": "completed", "rawOutput": {running_json}}}}}}})
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "STILL_LIVE_CHECK"}}}}}}}})
        time.sleep(30.0)
"#,
            running_json = serde_json::to_string(real_running_status).expect("json"),
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        let request = LaunchProviderRequest::new(
            "session-r3051-p3",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();
        let run = RuntimeProviderRun::new("run-r3051-p3", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("STILL_LIVE_CHECK")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw);
        assert!(
            super::events::has_active_real_background_work(&binding.state),
            "Status: RUNNING with log words like 'exited with code 1' / 'status: failed' / 'not running' must keep background work active"
        );
        // Pause while live build is running -> must NOT settle or end the process tree.
        fs::write(hook_root.join("continuation-paused"), b"1").expect("write pause");
        let drain = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            !drain.prompt_completed,
            "live background command whose log contains failure words must not be killed on pause"
        );
        assert!(
            super::take_handed_over_timers(run.id()).is_empty(),
            "no timer handover while live build runs"
        );

        // Now verify real DONE and CANCELED status answers DO drop the background task.
        let mut batch = crate::provider::ProviderPromptSignalBatch::default();
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-p3-session",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call_status_done",
                        "name": "manage_task",
                        "status": "in_progress",
                        "args": {
                            "Action": "status",
                            "TaskId": "749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821"
                        }
                    }
                }
            }),
            None,
            &mut batch,
        )
        .expect("status call");
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-p3-session",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_status_done",
                        "status": "completed",
                        "rawOutput": real_done_status
                    }
                }
            }),
            None,
            &mut batch,
        )
        .expect("status done");
        assert!(
            !super::events::has_active_real_background_work(&binding.state),
            "real Status: DONE answer must clear active background command"
        );
        // Also check real Status: CANCELED clears a tracked task.
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-p3-session",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call_cmd_canceled",
                        "name": "run_command",
                        "status": "in_progress",
                        "args": {"CommandLine": "sleep 30"}
                    }
                }
            }),
            None,
            &mut batch,
        )
        .expect("cmd2");
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-p3-session",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_cmd_canceled",
                        "status": "completed",
                        "rawOutput": "Tool is running as a background task with task id: 749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821"
                    }
                }
            }),
            None,
            &mut batch,
        )
        .expect("cmd2 update");
        assert!(super::events::has_active_real_background_work(
            &binding.state
        ));
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-p3-session",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call_status_canceled",
                        "name": "manage_task",
                        "status": "in_progress",
                        "args": {
                            "Action": "status",
                            "TaskId": "749caeb6-9c3a-484d-bfee-cf775e5ecb14/task-5821"
                        }
                    }
                }
            }),
            None,
            &mut batch,
        )
        .expect("status cancel call");
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-p3-session",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_status_canceled",
                        "status": "completed",
                        "rawOutput": real_canceled_status
                    }
                }
            }),
            None,
            &mut batch,
        )
        .expect("status cancel");
        assert!(
            !super::events::has_active_real_background_work(&binding.state),
            "real Status: CANCELED answer must clear active background command"
        );
    }

    /// Review finding 4 (Row 3051): one-shot timers that already fired while the turn stayed open
    /// (beside a real background command) must be dropped on handover instead of re-firing in 1s,
    /// and repeating cron schedules with `MaxIterations` must subtract runs that already elapsed.
    #[test]
    fn row3051_review_point4_already_fired_one_shots_and_elapsed_cron_iterations_are_not_rearmed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("mock-antigravity-r3051-p4.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time
session_id = "ag-p4-session"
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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": []}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        # Real build runs while the first 1-second one-shot and a 3-iteration every-second cron run.
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_bg_build", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "make all"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_bg_build", "status": "completed", "rawOutput": "Tool is running as a background task with task id: build-1"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_old_oneshot", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 1, "Prompt": "old check already fired"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_old_oneshot", "status": "completed", "rawOutput": {"taskId": "sched-old-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_bounded_cron", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "* * * * * *", "MaxIterations": 3, "Prompt": "bounded heartbeat"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_bounded_cron", "status": "completed", "rawOutput": {"taskId": "sched-cron-1"}}}})
        # Wait past the 1s one-shot and >=1 tick of the every-second cron while the build holds the turn open.
        time.sleep(2.2)
        # Build finishes; agent wakes inside the same turn, schedules a fresh 120s one-shot, then pauses.
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_bg_done", "name": "manage_task", "status": "in_progress", "args": {"Action": "status", "TaskId": "build-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_bg_done", "status": "completed", "rawOutput": "Task: build-1\nStatus: DONE\n"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_fresh_oneshot", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 120, "Prompt": "fresh still-pending check"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_fresh_oneshot", "status": "completed", "rawOutput": {"taskId": "sched-fresh-2"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "READY_TO_PAUSE_P4"}}}})
        time.sleep(30.0)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        let request = LaunchProviderRequest::new(
            "session-r3051-p4",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();
        let run = RuntimeProviderRun::new("run-r3051-p4", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("READY_TO_PAUSE_P4")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw);
        fs::write(hook_root.join("continuation-paused"), b"1").expect("write pause");
        let settle = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            settle.prompt_completed,
            "pause after build finishes must settle"
        );
        let handed = super::take_handed_over_timers(run.id());
        let oneshots: Vec<_> = handed
            .iter()
            .filter(|t| matches!(t.spec, super::AntigravityScheduleSpec::OneShot { .. }))
            .collect();
        assert_eq!(
            oneshots.len(),
            1,
            "already-fired one-shot must be dropped; only the fresh one-shot may be handed over: {handed:?}"
        );
        assert_eq!(oneshots[0].prompt, "fresh still-pending check");
        let crons: Vec<_> = handed
            .iter()
            .filter_map(|t| match &t.spec {
                super::AntigravityScheduleSpec::Cron { max_iterations, .. } => {
                    Some((t.prompt.as_str(), *max_iterations))
                }
                _ => None,
            })
            .collect();
        // After ~2.2s on an every-second cron with MaxIterations=3, at least 1 run already elapsed,
        // so MaxIterations must be strictly less than 3 (or dropped if all 3 elapsed).
        for (prompt, remaining) in crons {
            assert_eq!(prompt, "bounded heartbeat");
            assert!(
                remaining.is_some_and(|n| n < 3),
                "MaxIterations must subtract already-elapsed runs instead of restarting from 3: got {remaining:?}"
            );
        }
    }

    /// Review finding (round 2, Row 3051): an entry whose due time was invented (e.g. an
    /// unreadable CronExpression falling back to 60s) must never be dropped when turn progress
    /// occurs more than 60s later.
    #[test]
    fn row3051_review_r2_unreadable_cron_with_progress_after_60s_is_never_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("mock-antigravity-r3051-r2-cron.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time
session_id = "ag-r2-cron-session"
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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": []}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_bad_cron", "name": "schedule", "status": "in_progress", "args": {"CronExpression": "not a valid cron", "Prompt": "unreadable cron wake"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_bad_cron", "status": "completed", "rawOutput": {"taskId": "sched-bad-cron"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_other_oneshot", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 600, "Prompt": "other live timer"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_other_oneshot", "status": "completed", "rawOutput": {"taskId": "sched-other"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "READY_R2_CRON"}}}})
        time.sleep(30.0)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        let request = LaunchProviderRequest::new(
            "session-r3051-r2-cron",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();
        let run = RuntimeProviderRun::new("run-r3051-r2-cron", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("READY_R2_CRON")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw);
        // Simulate real turn progress 90 seconds after the schedule started (past the 60s
        // invented fallback due time, while another live timer also exists so the empty-list
        // backstop does not mask dropping the invented entry).
        let bad_started_at = binding
            .state
            .active_schedule_calls
            .iter()
            .find(|entry| entry.tool_call_id == "call_bad_cron")
            .expect("unreadable cron call must be tracked")
            .started_at_ms;
        binding.state.last_turn_progress_ms = bad_started_at.saturating_add(90_000);
        fs::write(hook_root.join("continuation-paused"), b"1").expect("write pause");
        let settle = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(settle.prompt_completed, "pause must settle");
        let handed = super::take_handed_over_timers(run.id());
        assert!(
            handed.iter().any(|t| t.prompt == "unreadable cron wake"),
            "invented 60s fallback due time for unreadable CronExpression must never be dropped after progress > 60s: {handed:?}"
        );
    }

    /// Review finding (round 2, Row 3051): a non-final pause with no tracked real background work
    /// must never drop every timer and settle with nothing handed over, even when a single
    /// one-shot's due time is at or before `last_turn_progress_ms`.
    #[test]
    fn row3051_review_r2_single_past_oneshot_at_pause_still_hands_over_newest_timer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("mock-antigravity-r3051-r2-single.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time
session_id = "ag-r2-single-session"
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
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": []}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": params.get("configId"), "currentValue": params.get("value")}]}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_single_oneshot", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 10, "Prompt": "single past oneshot"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_single_oneshot", "status": "completed", "rawOutput": {"taskId": "sched-single-1"}}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "READY_R2_SINGLE"}}}})
        time.sleep(30.0)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        let request = LaunchProviderRequest::new(
            "session-r3051-r2-single",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(dir.path().to_path_buf())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some(script.display().to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();
        let run = RuntimeProviderRun::new("run-r3051-r2-single", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn = PromptEnvelope::new("START", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut saw = false;
        while Instant::now() < deadline && !saw {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.chunks.iter().any(|c| {
                c.kind == TerminalOutputKind::ProviderOutput
                    && String::from_utf8_lossy(&c.bytes).contains("READY_R2_SINGLE")
            }) {
                saw = true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw);
        // Simulate last words arriving after the 10s one-shot came due while the turn paused
        // non-finally with no tracked real background work.
        let started_at = binding
            .state
            .active_schedule_calls
            .first()
            .expect("single oneshot tracked")
            .started_at_ms;
        binding.state.last_turn_progress_ms = started_at.saturating_add(15_000);
        fs::write(hook_root.join("continuation-paused"), b"1").expect("write pause");
        let settle = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(settle.prompt_completed, "pause must settle");
        let handed = super::take_handed_over_timers(run.id());
        assert_eq!(
            handed.len(),
            1,
            "non-final pause with no real background work must never settle with 0 timers; newest entry must be handed over: {handed:?}"
        );
        assert_eq!(handed[0].prompt, "single past oneshot");
    }

    #[cfg(unix)]
    #[test]
    fn row3324_steer_hook_records_positive_claim_and_discard_preserves_in_flight_claimed_files() {
        let dir = crate::test_temp_dir::TestTempDir::new("row3324-claim-unit");
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: Some("/bin/true".to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let mut channel = super::steer_hooks::AntigravitySteerChannel::from_env(
            "run-r3324-unit",
            &launch.pty_env,
        )
        .expect("steer channel");

        // (1) Enqueue two steers: claim the first via PreInvocation hook, leave the second
        // unclaimed -> taken/ records ONLY the hook-claimed prompt_id, never the unclaimed one.
        let env_claimed = PromptEnvelope::new("claimed steer", "", Vec::new(), Default::default())
            .with_steering(true)
            .with_prompt_id("prompt-claimed-1");
        channel
            .enqueue_steer("run-r3324-unit", &env_claimed, None)
            .expect("enqueue claimed");
        let mut hook_child = std::process::Command::new("node")
            .arg("./chariox-steer-hook.mjs")
            .current_dir(hook_root.join(".agents"))
            .env(super::ANTIGRAVITY_STEER_HOOK_DIR_ENV, &hook_root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn hook");
        {
            use std::io::Write as _;
            hook_child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(br#"{"hookEventName":"PreInvocation"}"#)
                .unwrap();
        }
        let hook_out = hook_child.wait_with_output().expect("wait hook");
        assert!(hook_out.status.success());
        assert!(String::from_utf8_lossy(&hook_out.stdout).contains("claimed steer"));

        let env_unclaimed =
            PromptEnvelope::new("unclaimed steer", "", Vec::new(), Default::default())
                .with_steering(true)
                .with_prompt_id("prompt-unclaimed-2");
        channel
            .enqueue_steer("run-r3324-unit", &env_unclaimed, None)
            .expect("enqueue unclaimed");

        // (2) Simulate an in-flight hook holding a file inside `claimed/` while `begin_turn` /
        // `discard_pending_steers` runs: the in-flight `claimed/` file must NOT be deleted until
        // `clear_claimed_dir_after_child_exit` runs after the child stops.
        let in_flight_claimed = hook_root.join("claimed").join("in-flight-hook.json");
        fs::write(&in_flight_claimed, br#"{"userMessage":"in flight"}"#).expect("write claimed");

        channel.begin_turn();
        assert!(
            in_flight_claimed.exists(),
            "begin_turn/discard_pending_steers must never delete an in-flight hook's claimed/ file"
        );
        assert_eq!(
            channel.take_claimed_steer_prompt_ids(),
            vec!["prompt-claimed-1".to_string()],
            "only hook-claimed steers must produce positive claim receipts in taken/"
        );
        // Non-destructive read: receipt stays on disk across crash/handover/DB error until
        // remove_claimed_steer_receipts runs after durable SQLite commit.
        assert_eq!(
            channel.take_claimed_steer_prompt_ids(),
            vec!["prompt-claimed-1".to_string()],
            "taken/ claim receipts must stay on disk until removed after durable commit"
        );
        super::remove_claimed_steer_receipts(&hook_root, &["prompt-claimed-1".to_string()]);
        assert!(
            channel.take_claimed_steer_prompt_ids().is_empty(),
            "taken/ claim receipts must clear once removed after durable commit"
        );

        channel.clear_claimed_dir_after_child_exit();
        assert!(
            !in_flight_claimed.exists(),
            "clear_claimed_dir_after_child_exit must clean leftover claimed/ files after child exit"
        );
    }

    /// Row 3324: continuation `session/prompt` steers must NOT be claimed on stdin write; they
    /// remain unclaimed on continuation error/cancel and are claimed (and persisted to
    /// `continuation/*.json`) only when real non-error progress or clean completion lands.
    #[test]
    fn row3324_continuation_steer_waits_for_progress_not_stdin_write() {
        let temp = crate::test_temp_dir::TestTempDir::new("agy-r3324-cont-claim");
        let gate_file = temp.path().join("release.gate");
        let script = temp.path().join("fake-agy-r3324-cont.py");
        fs::write(
            &script,
            format!(
                r#"#!/usr/bin/env python3
import json, os, sys, time
gate = {gate:?}
turn = 0
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"s-r3324-cont"}}}}), flush=True)
    elif method == "session/prompt":
        turn += 1
        if turn == 1:
            while not os.path.exists(gate):
                time.sleep(0.01)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif turn == 2:
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"error":{{"code":-32000,"message":"continuation boom"}}}}), flush=True)
        elif turn == 3:
            while not os.path.exists(gate + ".2"):
                time.sleep(0.01)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif turn == 4:
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s-r3324-cont","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"CONT_OK"}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif turn == 5:
            while not os.path.exists(gate + ".3"):
                time.sleep(0.01)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif turn == 6:
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"s-r3324-cont","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"\u26a0 NOT_FOUND (code 404): missing model"}}}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
    elif method == "session/set_config_option":
        params = msg.get("params") or {{}}
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"configOptions":[{{"id":params.get("configId","mode"),"currentValue":params.get("value","default")}}]}}}}), flush=True)
    elif mid is not None:
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
"#,
                gate = gate_file.display().to_string(),
            ),
        )
        .expect("write script");
        let mut perms = fs::metadata(&script).expect("stat").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("chmod");

        let mut launch = crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "antigravity-r3324-cont-test".to_string(),
            pty_target: None,
            pty_program: Some(script.to_string_lossy().into_owned()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(temp.path().to_path_buf()),
            structured_endpoint: None,
        };
        let mut hook_root_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("steer hook root");
        let hook_root = hook_root_guard.path().to_path_buf();
        hook_root_guard.persist_for_launch();

        let request = LaunchProviderRequest::new(
            "session-r3324-cont",
            "antigravity",
            "antigravity",
            "default",
            "",
        );
        let run = RuntimeProviderRun::new("run-r3324-cont", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        // Case 1: continuation fails with JSON-RPC error -> never claimed, no receipt on disk.
        let p1 = PromptEnvelope::new("TURN_1", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &p1).expect("submit turn 1");
        let s1 = PromptEnvelope::new("UNCLAIMED_ERR", "", Vec::new(), Default::default())
            .with_steering(true)
            .with_prompt_id("steer-r3324-err");
        submit_antigravity_prompt(&run, &mut binding.state, &s1).expect("stage steer 1");
        fs::write(&gate_file, "1").expect("release turn 1");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut claimed_1 = Vec::new();
        let mut done_1 = false;
        while Instant::now() < deadline && !done_1 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(
                super::read_claimed_steer_prompt_ids(&hook_root).is_empty(),
                "continuation steer must not persist receipt before real progress"
            );
            claimed_1.extend(batch.claimed_steer_prompt_ids);
            if batch.prompt_completed {
                done_1 = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done_1);
        assert!(
            claimed_1.is_empty(),
            "errored continuation must not claim: {claimed_1:?}"
        );

        // Case 2: continuation emits real assistant output -> claimed and persisted on disk.
        let p2 = PromptEnvelope::new("TURN_2", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &p2).expect("submit turn 2");
        let s2 = PromptEnvelope::new("UNCLAIMED_OK", "", Vec::new(), Default::default())
            .with_steering(true)
            .with_prompt_id("steer-r3324-ok");
        submit_antigravity_prompt(&run, &mut binding.state, &s2).expect("stage steer 2");
        fs::write(format!("{}.2", gate_file.display()), "1").expect("release turn 2");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut claimed_2 = Vec::new();
        let mut done_2 = false;
        while Instant::now() < deadline && !done_2 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            claimed_2.extend(batch.claimed_steer_prompt_ids);
            if batch.prompt_completed {
                done_2 = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done_2);
        assert!(
            claimed_2.iter().any(|id| id == "steer-r3324-ok"),
            "continuation with real progress must claim its steer: {claimed_2:?}"
        );
        assert_eq!(
            super::read_claimed_steer_prompt_ids(&hook_root),
            vec!["steer-r3324-ok".to_string()],
            "continuation receipt must persist on disk until durable commit removes it"
        );
        super::remove_claimed_steer_receipts(&hook_root, &["steer-r3324-ok".to_string()]);

        // Case 3: continuation emits a warning-error chunk followed by result -> must NOT claim.
        let p3 = PromptEnvelope::new("TURN_3", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &p3).expect("submit turn 3");
        let s3 = PromptEnvelope::new("UNCLAIMED_WARN_ERR", "", Vec::new(), Default::default())
            .with_steering(true)
            .with_prompt_id("steer-r3324-warn-err");
        submit_antigravity_prompt(&run, &mut binding.state, &s3).expect("stage steer 3");
        fs::write(format!("{}.3", gate_file.display()), "1").expect("release turn 3");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut claimed_3 = Vec::new();
        let mut done_3 = false;
        while Instant::now() < deadline && !done_3 {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            claimed_3.extend(batch.claimed_steer_prompt_ids);
            if batch.prompt_completed {
                done_3 = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done_3);
        assert!(
            claimed_3.is_empty(),
            "warning-error continuation followed by result must not claim: {claimed_3:?}"
        );
        assert!(
            super::read_claimed_steer_prompt_ids(&hook_root).is_empty(),
            "warning-error continuation must not persist receipt on disk"
        );
        drop(binding);
    }

    #[cfg(unix)]
    #[test]
    fn row3324_handover_preserves_pending_continuation_steers_and_schedule_continuation_resets_output_flag(
    ) {
        let dir = crate::test_temp_dir::TestTempDir::new("row3324-handover-cont");
        let script = dir.path().join("mock-acp-handover-cont.py");
        let script_body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-handover-cont-1"
turn = 0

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
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif method in ("session/new", "session/resume"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": session_id, "configOptions": [{"id": "model", "currentValue": "gemini-test"}, {"id": "mode", "currentValue": "default"}]}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"configOptions": [{"id": "model", "currentValue": "gemini-test"}, {"id": "mode", "currentValue": "default"}]}})
    elif method == "session/prompt":
        turn += 1
        if turn == 1:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "TURN1_OUTPUT"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "sched-1", "name": "schedule", "status": "in_progress", "args": {"DurationSeconds": 120, "Prompt": "wake"}}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "sched-1", "status": "completed", "rawOutput": {"taskId": "task-sched-1"}}}})
            time.sleep(30.0)
        else:
            time.sleep(30.0)
"#;
        fs::write(&script, script_body).expect("write mock script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut launch = crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "antigravity-r3324-handover-cont-test".to_string(),
            pty_target: None,
            pty_program: Some(script.to_string_lossy().into_owned()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(dir.path().to_path_buf()),
            structured_endpoint: None,
        };
        let mut hook_guard = super::attach_antigravity_steer_hooks(&mut launch)
            .expect("attach steer hooks")
            .expect("hook root");
        let hook_root = hook_guard.path().to_path_buf();
        hook_guard.persist_for_launch();

        let request = LaunchProviderRequest::new(
            "sess-handover-cont",
            "antigravity",
            "antigravity",
            "default",
            "",
        );
        let mut run = RuntimeProviderRun::new("run-handover-cont", &request, launch);
        run.mark_running();

        let mut binding = initialize_antigravity_runtime(&run).expect("init runtime");
        let p1 = PromptEnvelope::new("TURN_1", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &p1).expect("submit turn 1");

        // Wait for TURN1_OUTPUT and the completed schedule tool call.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if binding.state.turn_emitted_assistant_output
                && !binding.state.active_schedule_calls.is_empty()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding.state.turn_emitted_assistant_output);
        assert!(!binding.state.active_schedule_calls.is_empty());

        // Stage an unclaimed steer and trigger schedule-pause continuation settlement.
        let steer = PromptEnvelope::new("CONT_STEER", "", Vec::new(), Default::default())
            .with_steering(true)
            .with_prompt_id("steer-sched-cont-1");
        submit_antigravity_prompt(&run, &mut binding.state, &steer).expect("stage steer");
        fs::write(hook_root.join("continuation-paused"), "{}").expect("write continuation-paused");
        binding.state.last_turn_progress_ms = 1;
        let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            !batch.prompt_completed,
            "continuation should keep turn open"
        );
        assert_eq!(
            binding.state.pending_continuation_steer_prompt_ids,
            vec!["steer-sched-cont-1".to_string()],
            "schedule-pause continuation must track pending continuation steer"
        );
        assert!(
            !binding.state.turn_emitted_assistant_output,
            "schedule-pause continuation must reset turn_emitted_assistant_output before new output"
        );
        assert!(
            binding.state.turn_error_banner.is_none(),
            "schedule-pause continuation must clear turn_error_banner"
        );

        // Verify hot-reload handover serializes and restores pending_continuation_steer_prompt_ids.
        let handover =
            super::hand_over_antigravity_runtime(binding.state).expect("hand over runtime");
        let serialized = serde_json::to_vec(&handover).expect("serialize handover");
        let restored_handover: super::AntigravityHandover =
            serde_json::from_slice(&serialized).expect("deserialize handover");
        let adopted = unsafe {
            super::handover::adopt(
                &run,
                restored_handover,
                Default::default(),
                &Default::default(),
                &Default::default(),
            )
        }
        .expect("adopt handover");
        assert_eq!(
            adopted.pending_continuation_steer_prompt_ids,
            vec!["steer-sched-cont-1".to_string()],
            "handover must preserve pending_continuation_steer_prompt_ids across hot reload"
        );
        assert_eq!(
            super::steer_hook_dir_for_run(run.id()).as_deref(),
            Some(hook_root.as_path()),
            "steer_hook_dir_for_run must resolve the adopted hook dir after handover"
        );
        drop(adopted);
        super::cleanup_antigravity_steer_hook_dir(&hook_root);
    }
}
