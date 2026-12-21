mod events;
#[cfg(unix)]
mod handover;
mod lifecycle;
mod process;
mod protocol;
mod state;
mod steer_hooks;
mod watchdog;

#[cfg(unix)]
pub(crate) use handover::{hand_over_antigravity_runtime, AntigravityHandover};
#[cfg(test)]
pub(crate) use lifecycle::initialize_antigravity_runtime;
pub(crate) use lifecycle::{
    abort_antigravity_turn, drain_antigravity_events,
    initialize_antigravity_runtime_with_credentials, run_antigravity_utility_prompt,
    submit_antigravity_prompt,
};
pub(crate) use state::{
    AntigravityRunSelection, AntigravityRuntimeBinding, AntigravityRuntimeState,
};
pub(crate) use steer_hooks::{
    attach_antigravity_steer_hooks, cleanup_antigravity_steer_hook_dir,
    strip_antigravity_steer_hook_args, ANTIGRAVITY_STEER_HOOK_DIR_ENV,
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
                })
            }
        }

        // 1. Verify card registry UTF-8 boundary truncation & non-sudo question prefix.
        let unicode_args = format!("{{\"cmd\":\"{}\"}}", "é".repeat(400));
        let perm_card = crate::runtime::state::antigravity_native_permission_card(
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

        let question_card = crate::runtime::state::antigravity_native_question_card(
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
    fn stalled_turn_after_partial_output_settles_preserves_session_and_resumes_next_prompt() {
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-stall-partial-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let trace_file = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-stall-trace-{}-{:08x}.jsonl",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = format!(
            r#"#!/usr/bin/env python3
import json, sys, time

TRACE = {trace:?}
session_id = "ag-stall-sess-1"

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
        if "STALL_AFTER_CHUNK" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "PARTIAL_OUTPUT"}}}}}}}})
            time.sleep(30)
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "OK:" + text}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            trace = trace_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        // Turn 1 establishes session_id cleanly.
        let turn1 = PromptEnvelope::new("turn1", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn1");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut t1_done = false;
        while Instant::now() < deadline && !t1_done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch.prompt_completed {
                t1_done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t1_done, "turn 1 must complete");
        assert_eq!(binding.state.session_id(), Some("ag-stall-sess-1"));

        // Turn 2 emits a partial chunk then never sends a final JSON-RPC response.
        let turn2 = PromptEnvelope::new("STALL_AFTER_CHUNK", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn2).expect("submit turn2");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_partial = false;
        while Instant::now() < deadline && !saw_partial {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            if batch
                .chunks
                .iter()
                .any(|c| String::from_utf8_lossy(&c.bytes).contains("PARTIAL_OUTPUT"))
            {
                saw_partial = true;
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            saw_partial,
            "turn 2 must observe partial output before stalling"
        );

        // Backdate last activity past the stall timeout: watchdog must settle without replay.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let settled =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain stall");
        assert!(settled.prompt_completed, "stalled turn must settle");
        assert!(
            settled.terminal_failure.is_some(),
            "stalled turn must report a terminal failure"
        );
        assert!(
            settled.turn_outcome.is_some(),
            "stalled turn must carry a definitive TurnOutcome"
        );
        assert_eq!(
            settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-stall-sess-1"),
            "stalled turn settlement must preserve session_id for resume"
        );

        // Turn 3 (the queued prompt) runs cleanly on a restarted child via session/resume.
        let turn3 = PromptEnvelope::new("QUEUED_AFTER_STALL", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn3).expect("submit turn3");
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
        assert!(t3_done, "turn 3 must complete after turn 2 settled");
        assert!(t3_out.contains("OK:QUEUED_AFTER_STALL"), "got: {t3_out}");

        let trace = fs::read_to_string(&trace_file).unwrap_or_default();
        assert!(
            trace.contains(r#""method": "session/resume", "sessionId": "ag-stall-sess-1""#),
            "restarted child must resume preserved session_id: {trace}"
        );
        assert_eq!(
            trace.matches("STALL_AFTER_CHUNK").count(),
            1,
            "turn after runtime message must never be replayed: {trace}"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
        let _ = fs::remove_file(&trace_file);
    }

    #[test]
    fn silent_unacknowledged_turn_restarts_once_and_fails_if_retry_also_stalls() {
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-stall-silent-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let count_file = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-stall-count-{}-{:08x}.txt",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

COUNT = {count:?}
session_id = "ag-silent-sess-1"

def bump():
    n = int(open(COUNT).read().strip()) if os.path.exists(COUNT) else 0
    n += 1
    open(COUNT, "w").write(str(n))
    return n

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
        bump()
        # Stay completely silent on every attempt to verify bounded single restart.
        time.sleep(30)
"#,
            count = count_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let turn1 = PromptEnvelope::new("silent-prompt", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit");

        // Wait until child #1 has actually received the initial session/prompt.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if fs::read_to_string(&count_file).unwrap_or_default().trim() == "1" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(&count_file).unwrap_or_default().trim(),
            "1",
            "child #1 must receive initial prompt"
        );

        // First stall with zero runtime messages triggers a single bounded restart.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let first = drain_antigravity_events(&run, &mut binding.state, None).expect("drain 1");
        assert!(
            !first.prompt_completed,
            "first unacknowledged stall must restart and retry rather than failing immediately"
        );
        assert!(
            first
                .chunks
                .iter()
                .any(|chunk| chunk.kind == TerminalOutputKind::ProviderStatus),
            "restart should emit a ProviderStatus retry notice"
        );

        // Wait until restarted child #2 has actually received the retried session/prompt.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if fs::read_to_string(&count_file).unwrap_or_default().trim() == "2" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(&count_file).unwrap_or_default().trim(),
            "2",
            "bounded watchdog must attempt exactly 1 initial prompt + 1 restart retry"
        );

        // Second stall after the single restart must fail definitively without restarting again.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let second = drain_antigravity_events(&run, &mut binding.state, None).expect("drain 2");
        assert!(second.prompt_completed, "second stall must settle the turn");
        assert!(second.terminal_failure.is_some());
        let outcome = second
            .turn_outcome
            .as_ref()
            .expect("second stall must carry TurnOutcome");
        assert_eq!(
            (outcome.kind, outcome.retryable),
            (crate::provider::TurnOutcomeKind::StreamEnded, true),
            "second stall must be retryable StreamEnded, not Other: {outcome:?}"
        );
        let notice = outcome.notice();
        let lower = notice.to_ascii_lowercase();
        for forbidden in [
            "runtime events",
            "bounded",
            "settled",
            "acp",
            "kernel",
            "check the provider account",
        ] {
            assert!(
                !lower.contains(forbidden),
                "antigravity stall notice leaked `{forbidden}`: `{notice}`"
            );
        }
        assert!(
            first.chunks.iter().all(|chunk| {
                !String::from_utf8_lossy(&chunk.bytes)
                    .to_ascii_lowercase()
                    .contains("runtime unresponsive")
            }),
            "retry status must not contain `runtime unresponsive`"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
        let _ = fs::remove_file(&count_file);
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
    fn active_native_tool_and_runtime_mcp_tool_wait_prevent_false_stall() {
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-long-tool-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-tool-sess-1"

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
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tool-long-1",
                    "name": "run_command",
                    "status": "in_progress"
                }
            }
        })
        time.sleep(30)
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let turn = PromptEnvelope::new("long tool", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn).expect("submit");

        // Wait for the in-progress native tool update.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && binding.state.active_tool_ids.is_empty() {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding.state.active_tool_ids.contains("tool-long-1"));

        // Backdate past stall timeout while native tool is still running: must NOT stall.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let during_tool = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            !during_tool.prompt_completed && during_tool.terminal_failure.is_none(),
            "active native tool must not false-positive as a stall"
        );

        // Simulate tool completion, then hold a Chariox runtime MCP tool wait: must NOT stall.
        binding.state.active_tool_ids.remove("tool-long-1");
        let mcp_wait = crate::provider::begin_claude_runtime_tool_wait(run.id());
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let during_mcp = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            !during_mcp.prompt_completed && during_mcp.terminal_failure.is_none(),
            "in-flight runtime MCP tool wait must not false-positive as a stall"
        );
        drop(mcp_wait);

        // Once both native tool and MCP wait are gone, quiet past timeout settles the turn.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let after_done = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            after_done.prompt_completed && after_done.terminal_failure.is_some(),
            "turn silent after tools finish must settle cleanly"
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
    fn statusless_tool_update_and_extra_terminal_statuses_do_not_wedge_stall_watchdog() {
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

        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let settled = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
        assert!(
            settled.prompt_completed && settled.terminal_failure.is_some(),
            "stalled turn after completed tool + trailing content update must settle"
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
    fn unclaimed_steer_continuation_preserves_hidden_system_context_on_stall_retry() {
        let script = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-r944-cont-ctx-{}-{:08x}.py",
            std::process::id(),
            rand::random::<u32>()
        ));
        let trace_file = std::env::temp_dir().join(format!(
            "chariox-mock-antigravity-r944-cont-ctx-trace-{}-{:08x}.jsonl",
            std::process::id(),
            rand::random::<u32>()
        ));
        let body = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

TRACE = {trace:?}
session_id = "ag-r944-cont-1"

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
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"protocolVersion": 1, "agentCapabilities": {{"loadSession": True, "_meta": {{"antigravity": {{"systemPrompt": {{"append": True}}}}}}}}}}}})
    elif method in ("session/new", "session/resume"):
        append = (((params.get("_meta") or {{}}).get("antigravity") or {{}}).get("systemPrompt") or {{}}).get("append")
        log({{"method": method, "sessionId": params.get("sessionId"), "append": append}})
        if method == "session/resume" and params.get("sessionId"):
            session_id = params["sessionId"]
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        text = " ".join(b.get("text", "") for b in (params.get("prompt") or []) if b.get("type") == "text")
        log({{"method": "session/prompt", "text": text}})
        if "START_MAX_TURNS" in text:
            time.sleep(0.15)
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "max_turn_requests"}}}})
        else:
            # First continuation attempt stays silent so stall watchdog restarts + resumes.
            if not os.path.exists(TRACE + ".retried"):
                open(TRACE + ".retried", "w").write("1")
                time.sleep(30)
            else:
                send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "CONT_RETRIED_OK"}}}}}}}})
                send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            trace = trace_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r944-ctx",
            "antigravity",
            "antigravity",
            "default",
            "",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let mut launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "antigravity:test-r944-ctx".to_string(),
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

        let run = RuntimeProviderRun::new("run-r944-ctx", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");

        let t1 = PromptEnvelope::new(
            "START_MAX_TURNS",
            "HIDDEN_RUNTIME_SYSTEM_CONTEXT",
            Vec::new(),
            Default::default(),
        );
        submit_antigravity_prompt(&run, &mut binding.state, &t1).expect("submit t1");

        let mut steer = PromptEnvelope::new("continue work", "", Vec::new(), Default::default());
        steer.steering = true;
        submit_antigravity_prompt(&run, &mut binding.state, &steer).expect("enqueue steer");

        // Drain until Turn 1 finishes and the unclaimed-steer continuation is dispatched.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(!batch.prompt_completed);
            if std::path::Path::new(&format!("{}.retried", trace_file.display())).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let retry_state = binding
            .state
            .active_prompt_retry
            .as_ref()
            .expect("continuation must retain retry state");
        assert_eq!(
            retry_state.session_append_context,
            "HIDDEN_RUNTIME_SYSTEM_CONTEXT"
        );
        assert!(retry_state.session_append_hash.is_some());

        // Trigger bounded stall restart on the silent continuation and confirm resume keeps append context.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let restart_batch =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain restart");
        assert!(!restart_batch.prompt_completed);

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut done = false;
        let mut out = String::new();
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
        assert!(done, "retried continuation must complete");
        assert!(out.contains("CONT_RETRIED_OK"), "got: {out}");

        let trace = fs::read_to_string(&trace_file).unwrap_or_default();
        assert!(
            trace.contains(r#""method": "session/resume", "sessionId": "ag-r944-cont-1", "append": "HIDDEN_RUNTIME_SYSTEM_CONTEXT""#),
            "continuation stall restart must preserve systemPrompt.append on session/resume: {trace}"
        );

        drop(binding);
        let _ = fs::remove_file(&script);
        let _ = fs::remove_file(&trace_file);
        let _ = fs::remove_file(format!("{}.retried", trace_file.display()));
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
    fn row1154_backgrounded_run_command_superseded_by_model_output_settles_on_stall_and_resumes() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1154-bg-stall");
        let script = dir.path().join("mock-acp-r1154.py");
        let trace_file = dir.path().join("trace.jsonl");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1154-sess-1"
trace_path = {trace_path:?}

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
    with open(trace_path, "a", encoding="utf-8") as f:
        f.write(json.dumps({{"method": method, "sessionId": params.get("sessionId")}}) + "\n")
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"protocolVersion": 1, "agentCapabilities": {{"loadSession": True}}}}}})
    elif method in ("session/new", "session/resume"):
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id, "configOptions": [{{"id": "mode", "currentValue": "default"}}]}}}})
    elif method == "session/set_config_option":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"configOptions": [{{"id": params.get("configId"), "currentValue": params.get("value")}}]}}}})
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if isinstance(b, dict))
        if "STALL_BG_CMD" in text:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call", "toolCallId": "call_bg_1154", "name": "run_command", "status": "in_progress", "args": {{"CommandLine": "sleep 120", "WaitMsBeforeAsync": 500}}}}}}}})
            time.sleep(0.05)
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "BG_STALL_OK"}}}}}}}})
            time.sleep(0.05)
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "call_bg_1154", "status": "in_progress", "content": [{{"type": "text", "text": "still running"}}]}} }}}})
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "config_option_update", "configOptions": [{{"id": "mode", "currentValue": "default"}}]}} }}}})
            time.sleep(30)
        else:
            send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": session_id, "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "RESUMED_OK_1154"}}}}}}}})
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            trace_path = trace_file.display().to_string()
        );
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("STALL_BG_CMD", "", Vec::new(), Default::default());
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
                    && String::from_utf8_lossy(&chunk.bytes).contains("BG_STALL_OK")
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
            "reconciled superseded run_command must clear ActivePromptState.active_tools so liveness can detect stalls"
        );

        // Metadata-only session/update notifications must NOT reset the watchdog or set provider_activity.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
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

        // Stall watchdog must now settle cleanly without waiting forever.
        let settled =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain stall");
        assert!(
            settled.prompt_completed,
            "silent turn after superseded backgrounded run_command must settle"
        );
        assert!(
            settled.terminal_failure.is_some(),
            "stalled turn must report terminal failure"
        );
        assert!(
            settled.turn_outcome.is_some(),
            "stalled turn must carry definitive TurnOutcome"
        );
        assert_eq!(
            settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-r1154-sess-1"),
            "session_id must be preserved for follow-up turn"
        );

        // Follow-up prompt resumes cleanly in the preserved session.
        let turn2 = PromptEnvelope::new("FOLLOW_UP", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn2).expect("submit turn 2");
        let mut resumed_out = String::new();
        let mut turn2_done = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !turn2_done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain t2");
            for chunk in batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    resumed_out.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            if batch.prompt_completed {
                assert!(batch.terminal_failure.is_none());
                turn2_done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(turn2_done && resumed_out.contains("RESUMED_OK_1154"));
        let trace = fs::read_to_string(&trace_file).expect("read trace");
        assert!(
            trace.contains(r#""method": "session/resume", "sessionId": "ag-r1154-sess-1""#),
            "follow-up turn must resume preserved session: {trace}"
        );
        drop(binding);
    }

    #[cfg(unix)]
    #[test]
    fn row1154_adopted_handover_turn_arms_stall_watchdog() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1154-handover-stall");
        let script = dir.path().join("mock-acp-handover-stall.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1154-handover-1"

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
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "BEFORE_SWAP_STALL"}}}})
        time.sleep(30)
"#;
        fs::write(&script, body).expect("write script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run_id = format!("run-r1154-handover-{:08x}", rand::random::<u32>());
        let make_run = |id: &str| {
            let request = LaunchProviderRequest::new(
                "session-r1154-handover",
                "antigravity",
                "antigravity",
                "default",
                "",
            )
            .with_agent_id("agent-r1154-handover")
            .with_execution_mode(AgentExecutionMode::Build)
            .with_permission_level(AgentPermissionLevel::Yolo);
            let launch = ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "antigravity:r1154-handover".to_string(),
                pty_target: None,
                pty_program: Some(script.display().to_string()),
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(dir.path().to_path_buf()),
                structured_endpoint: Some("stdio://antigravity".to_string()),
            };
            RuntimeProviderRun::new(id, &request, launch)
        };

        let run_before = make_run(&run_id);
        let mut binding = initialize_antigravity_runtime(&run_before).expect("init");
        let turn = PromptEnvelope::new("go", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run_before, &mut binding.state, &turn).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_chunk = false;
        while Instant::now() < deadline && !saw_chunk {
            let batch =
                drain_antigravity_events(&run_before, &mut binding.state, None).expect("drain");
            if batch
                .chunks
                .iter()
                .any(|c| String::from_utf8_lossy(&c.bytes).contains("BEFORE_SWAP_STALL"))
            {
                saw_chunk = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_chunk);

        let handover = super::hand_over_antigravity_runtime(binding.state).expect("hand over");
        let round_tripped: super::AntigravityHandover =
            serde_json::from_slice(&serde_json::to_vec(&handover).expect("ser")).expect("de");
        crate::hot_reload::adopt_antigravity_for_tests(&run_id, round_tripped);

        let run_after = make_run(&run_id);
        let mut adopted = initialize_antigravity_runtime(&run_after).expect("adopt");
        submit_antigravity_prompt(&run_after, &mut adopted.state, &turn).expect("release adopted");

        // Adopted turn that goes silent past the stall timeout must settle cleanly.
        adopted
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let settled =
            drain_antigravity_events(&run_after, &mut adopted.state, None).expect("drain stall");
        assert!(
            settled.prompt_completed && settled.terminal_failure.is_some(),
            "silent adopted turn must settle via armed watchdog"
        );
        drop(adopted);
    }

    #[test]
    fn row1389_glass_backgrounded_run_command_with_nonfinal_stop_and_urgent_steer_settles_and_resumes(
    ) {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1389-glass");
        let script = dir.path().join("mock-acp-r1389-glass.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1389-glass-sess-1"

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
        if "GLASS_FREEZE" in text:
            # Emulates glass task-3180: run_command backgrounds in_progress, model emits final text,
            # then trailing non-terminal tool_call_update + config_option_update arrive while hung.
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_cat_3180", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "cat", "WaitMsBeforeAsync": 5000}}}})
            time.sleep(0.05)
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "PUBLISHED_C1624_YIELDING"}}}})
            time.sleep(0.05)
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call_cat_3180", "status": "in_progress", "content": [{"type": "text", "text": "still running"}]}}})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "config_option_update", "configOptions": [{"id": "mode", "currentValue": "default"}]}}})
            time.sleep(30)
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "GLASS_RESUMED_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r1389-glass",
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

        let run = RuntimeProviderRun::new("run-r1389-glass", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("GLASS_FREEZE", "", Vec::new(), Default::default());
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
                    && String::from_utf8_lossy(&chunk.bytes).contains("PUBLISHED_C1624_YIELDING")
                {
                    saw_output = true;
                }
            }
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_output, "must observe final assistant text");
        assert!(
            binding.state.active_tool_ids.is_empty(),
            "superseded backgrounded run_command must clear active_tool_ids: {:?}",
            binding.state.active_tool_ids
        );
        assert_eq!(
            activity.running_tool(),
            None,
            "reconciled superseded run_command must clear ActivePromptState.running_tool"
        );

        // Trailing non-terminal tool_call_update on superseded tool must NOT mark provider_activity
        // or reset turn_watchdog.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let mut trailing_batch = crate::provider::ProviderPromptSignalBatch::default();
        super::events::apply_antigravity_message(
            &run,
            &mut binding.state,
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "ag-r1389-glass-sess-1",
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_cat_3180",
                        "status": "in_progress",
                        "content": [{"type": "text", "text": "still waiting on stdin"}]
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

        // Invoke real Stop hook with fullyIdle=false, continuationActive=true (antigravity paused
        // on background task-3180). Must write continuation-paused and NOT stop-allowed.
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
        assert!(
            !hook_root.join("stop-allowed").exists(),
            "non-final Stop must not write stop-allowed"
        );
        assert!(
            hook_root.join("continuation-paused").exists(),
            "non-final Stop must write continuation-paused marker"
        );

        // Reset watchdog to fresh silence (20 s < 120 s) and attempt an urgent steer while paused.
        // Because Antigravity is paused on a background continuation (no hooks will fire), steering
        // must be explicitly rejected with ProviderPromptSteerRejected (never silently marked
        // delivered) and record the waiting steer so the stalled continuation settles after 15 s.
        binding
            .state
            .turn_watchdog
            .record_runtime_message(Instant::now());
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(20));
        let mut urgent =
            PromptEnvelope::new("URGENT_STEER_388711", "", Vec::new(), Default::default());
        urgent.steering = true;
        let steer_err = submit_antigravity_prompt(&run, &mut binding.state, &urgent)
            .expect_err("steer while continuation-paused must be rejected, not silently accepted");
        assert!(
            matches!(
                steer_err,
                crate::error::DaemonError::ProviderPromptSteerRejected { .. }
            ),
            "expected ProviderPromptSteerRejected, got {steer_err:?}"
        );
        assert!(
            binding.state.steer_rejected_while_paused_at.is_some(),
            "rejected steer while paused must arm the paused-continuation watchdog"
        );

        // Backdate continuation-paused and steer_rejected_while_paused_at past 15 s.
        let backdate = |path: &std::path::Path, seconds_ago: u64| {
            let status = Command::new("python3")
                .arg("-c")
                .arg("import os, sys, time; p=sys.argv[1]; t=time.time()-float(sys.argv[2]); os.utime(p, (t, t))")
                .arg(path)
                .arg(seconds_ago.to_string())
                .status()
                .expect("backdate mtime");
            assert!(status.success());
        };
        backdate(&hook_root.join("continuation-paused"), 20);
        binding.state.steer_rejected_while_paused_at =
            Some(Instant::now() - Duration::from_secs(20));

        let settled =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain paused steer");
        assert!(
            settled.prompt_completed,
            "paused continuation with waiting urgent steer must settle definitively"
        );
        let failure_msg = settled
            .terminal_failure
            .as_deref()
            .expect("stalled continuation must report terminal failure");
        assert!(
            failure_msg.contains("steering message"),
            "failure diagnostic must mention the waiting steering message: {failure_msg}"
        );
        assert!(
            settled.turn_outcome.is_some(),
            "stalled continuation must carry definitive TurnOutcome"
        );
        assert_eq!(
            settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-r1389-glass-sess-1")
        );

        // Next turn resumes preserved session cleanly on a fresh child.
        let turn2 = PromptEnvelope::new("RESUME_AFTER_GLASS", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn2).expect("submit turn 2");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut resumed = String::new();
        let mut done = false;
        while Instant::now() < deadline && !done {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain t2");
            for chunk in &batch.chunks {
                if chunk.kind == TerminalOutputKind::ProviderOutput {
                    resumed.push_str(&String::from_utf8_lossy(&chunk.bytes));
                }
            }
            if batch.prompt_completed {
                assert!(batch.terminal_failure.is_none());
                done = true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            done && resumed.contains("GLASS_RESUMED_OK"),
            "got {resumed:?}"
        );
    }

    #[test]
    fn row1389_uiplane_zero_text_backgrounded_run_command_with_nonfinal_stop_settles_on_watchdog() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1389-uiplane");
        let script = dir.path().join("mock-acp-r1389-uiplane.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1389-uiplane-sess-1"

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
        if "UIPLANE_ZERO_TEXT" in text:
            # Emulates run_command backgrounding with zero subsequent model text before Stop(fullyIdle=false).
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_node_1516", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "node --test", "WaitMsBeforeAsync": 10000}}}})
            time.sleep(30)
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "UIPLANE_RESUMED_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let request = LaunchProviderRequest::new(
            "session-r1389-uiplane",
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

        let run = RuntimeProviderRun::new("run-r1389-uiplane", &request, launch);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("UIPLANE_ZERO_TEXT", "", Vec::new(), Default::default());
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
        assert!(binding.state.active_tool_ids.contains("call_node_1516"));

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

        // Drain while still inside 120 s watchdog: continuation-paused must reconcile active_tool_ids.
        let mid = drain_antigravity_events(&run, &mut binding.state, None).expect("drain mid");
        for chunk in &mid.chunks {
            if chunk.kind == TerminalOutputKind::ProviderTool {
                activity.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
            }
        }
        assert!(!mid.prompt_completed);
        assert!(
            binding.state.active_tool_ids.is_empty(),
            "continuation-paused must reconcile open tools even without model text"
        );
        assert_eq!(activity.running_tool(), None);

        // Past 120 s silence: turn must settle definitively.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let settled =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain stall");
        assert!(
            settled.prompt_completed,
            "silent zero-text continuation must settle on watchdog"
        );
        assert!(settled.terminal_failure.is_some());
        assert!(settled.turn_outcome.is_some());
    }

    #[test]
    fn row1389_silent_foreground_native_tool_without_stop_hits_active_tool_ceiling() {
        let dir = crate::test_temp_dir::TestTempDir::new("agy-r1389-fg-tool");
        let script = dir.path().join("mock-acp-r1389-fg.py");
        let body = r#"#!/usr/bin/env python3
import json, sys, time

session_id = "ag-r1389-fg-sess-1"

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
        if "HANG_FG_TOOL" in text:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "tool_call", "toolCallId": "call_fg_hang", "name": "run_command", "status": "in_progress", "args": {"CommandLine": "sleep 9999"}}}})
            time.sleep(30)
        else:
            send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session_id, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "FG_RESUMED_OK"}}}})
            send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#;
        fs::write(&script, body).expect("write mock script");
        #[cfg(unix)]
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");

        let run = mock_run(&script, "", None);
        let mut binding = initialize_antigravity_runtime(&run).expect("init");
        let turn1 = PromptEnvelope::new("HANG_FG_TOOL", "", Vec::new(), Default::default());
        submit_antigravity_prompt(&run, &mut binding.state, &turn1).expect("submit turn 1");

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && binding.state.active_tool_ids.is_empty() {
            let batch = drain_antigravity_events(&run, &mut binding.state, None).expect("drain");
            assert!(!batch.prompt_completed);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding.state.active_tool_ids.contains("call_fg_hang"));

        // At 125 s (< 600 s active-tool ceiling), a normal foreground tool stays running.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(125));
        let still_running =
            drain_antigravity_events(&run, &mut binding.state, None).expect("drain 125s");
        assert!(
            !still_running.prompt_completed,
            "active foreground tool must not be killed at 125 s"
        );

        // Past the 600 s silent active-tool ceiling, the turn must settle definitively.
        binding
            .state
            .turn_watchdog
            .backdate_last_activity(Duration::from_secs(480));
        let settled = drain_antigravity_events(&run, &mut binding.state, None).expect("drain 605s");
        assert!(
            settled.prompt_completed,
            "silent hung native tool past active-tool ceiling must settle definitively"
        );
        assert!(settled.terminal_failure.is_some());
        assert!(settled.turn_outcome.is_some());
        assert_eq!(
            settled
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::antigravity_session_id),
            Some("ag-r1389-fg-sess-1")
        );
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
}
