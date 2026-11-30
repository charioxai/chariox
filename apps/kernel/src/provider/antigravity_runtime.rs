mod events;
mod lifecycle;
mod process;
mod protocol;
mod state;

pub(crate) use lifecycle::{
    abort_antigravity_turn, drain_antigravity_events, initialize_antigravity_runtime,
    run_antigravity_utility_prompt, submit_antigravity_prompt,
};
pub(crate) use state::{
    AntigravityRunSelection, AntigravityRuntimeBinding, AntigravityRuntimeState,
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
                    {"id": "thought_level", "category": "thought_level", "type": "select", "currentValue": current_thought, "options": []}
                ]
            }
        })
    elif method == "session/prompt":
        blocks = params.get("prompt") or []
        text = " ".join(b.get("text", "") for b in blocks if b.get("type") == "text")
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

    fn mock_run(script: &PathBuf, model: &str, variant: Option<&str>) -> RuntimeProviderRun {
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
            crate::error::DaemonError::PromptSteerNotSubmitted { .. }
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
        send({"jsonrpc":"2.0","id":req_id,"result":{"sessionId":"ag-new-1","configOptions":[{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[]}]}})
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
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"sessionId":"ag-confirm-1","configOptions":[]}}}})
    elif method == "session/resume":
        sid = msg["params"]["sessionId"]
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"sessionId":sid,"configOptions":[{{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[]}}]}}}})
    elif method == "session/set_config_option":
        # Return success with empty configOptions (omitting the requested entry).
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"configOptions":[]}}}})
    elif method == "session/prompt":
        send({{"jsonrpc":"2.0","id":req_id,"result":{{"stopReason":"end_turn"}}}})
"#,
            marker = marker.display().to_string(),
        );
        fs::write(&path, script).expect("write confirm mock");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod confirm mock");

        let make_launch = |extra_env: Option<(&str, &str)>| {
            let mut env = BTreeMap::new();
            if let Some((k, v)) = extra_env {
                env.insert(k.to_string(), v.to_string());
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

        // 1. Missing mode confirmation in session/set_config_option must fail Plan submission.
        let plan_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Plan);
        let plan_run = RuntimeProviderRun::new("run-ag-omit-plan", &plan_req, make_launch(None));
        let mut binding = initialize_antigravity_runtime(&plan_run).expect("init plan");
        let err = submit_antigravity_prompt(&plan_run, &mut binding.state, &env)
            .expect_err("omitted mode confirmation must fail prompt submission");
        assert!(err
            .to_string()
            .contains("omitted confirmation for requested mode"));
        assert!(binding.state.active_mode.is_none());
        drop(binding);

        // 2. Missing thought_level confirmation in session/set_config_option must fail submission.
        let effort_req = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-4-neon",
        )
        .with_variant("high")
        .with_working_directory(std::env::temp_dir())
        .with_execution_mode(AgentExecutionMode::Build);
        let effort_run =
            RuntimeProviderRun::new("run-ag-omit-effort", &effort_req, make_launch(None));
        let mut binding = initialize_antigravity_runtime(&effort_run).expect("init effort");
        let err = submit_antigravity_prompt(&effort_run, &mut binding.state, &env)
            .expect_err("omitted effort confirmation must fail prompt submission");
        assert!(err
            .to_string()
            .contains("omitted confirmation for requested reasoning effort"));
        assert!(binding.state.active_variant.is_none());
        drop(binding);

        // 3. Consecutive child restart after a failed replacement must preserve pending_resume_session_id.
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
            make_launch(Some(("FAIL_INIT_ON_COUNT", "2"))),
        );
        let mut binding = initialize_antigravity_runtime(&resume_run).expect("init #1");
        binding.state.session_id = Some("ag-keep-me".to_string());
        // Simulate retired first child; restart #2 fails initialize after saving pending_resume_session_id.
        let _ = binding.state.child.kill();
        let _ = binding.state.child.wait();
        let restart_err = submit_antigravity_prompt(&resume_run, &mut binding.state, &env)
            .expect_err("second child init should fail");
        assert!(restart_err.to_string().contains("transient init failure"));
        let _ = binding.state.child.wait();
        assert!(binding.state.session_id.is_none());
        assert_eq!(
            binding.state.pending_resume_session_id.as_deref(),
            Some("ag-keep-me")
        );
        // Restart #3 succeeds and must still resume "ag-keep-me" rather than calling session/new.
        submit_antigravity_prompt(&resume_run, &mut binding.state, &env)
            .expect("third child should resume preserved session id");
        assert_eq!(binding.state.session_id(), Some("ag-keep-me"));
        assert!(binding.state.pending_resume_session_id.is_none());
        drop(binding);

        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&marker);
    }
}
