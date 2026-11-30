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
        let mut request = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "default",
            model,
        )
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
}
