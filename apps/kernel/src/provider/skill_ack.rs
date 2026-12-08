//! MP-08 / MP-10 / MP-11: receipts from official completed runtime-tool results.
//! This observes provider protocol data before transcript truncation. It never
//! accepts assistant prose, a tool invocation alone, or a failed response.
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SkillToolDeliveryAcknowledgement {
    pub prompt_id: String,
    pub skill_id: String,
    pub digest: String,
}

pub(crate) fn completed_skill_tool(
    tool: &str,
    arguments: &Value,
    output: &Value,
) -> Option<SkillToolDeliveryAcknowledgement> {
    if crate::transport::runtime_tools::canonical_skill_tool_name(tool)
        != Some(crate::transport::runtime_tools::LOAD_SKILL_TOOL)
    {
        return None;
    }
    let args: crate::transport::runtime_tools::LoadSkillArgs =
        serde_json::from_value(arguments.clone()).ok()?;
    let origin = args.origin_prompt_id.as_str();
    if origin.is_empty() || origin.len() > 256 || args.skill_id.is_empty() {
        return None;
    }
    // The call may name the skill or pass its id; the kernel resolved it once and
    // returned the canonical id with the body, so the receipt carries that id.
    let (skill_id, digest) = delivered_body(output, 0)?;
    Some(SkillToolDeliveryAcknowledgement {
        prompt_id: origin.into(),
        skill_id,
        digest,
    })
}

/// OpenCode's own `skill` tool completed for a native skill: the harness loaded it.
/// Returns the invoked name; only a completed call with a result counts.
pub(crate) fn completed_native_skill_tool(
    kind: crate::terminal::TerminalOutputKind,
    bytes: &[u8],
) -> Option<String> {
    if kind != crate::terminal::TerminalOutputKind::ProviderTool {
        return None;
    }
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if value.get("tool").and_then(Value::as_str) != Some("skill")
        || value.get("status").and_then(Value::as_str) != Some("completed")
        || value
            .get("error")
            .is_some_and(|error| !error.is_null() && error.as_str() != Some(""))
        || value
            .get("output")
            .is_none_or(|output| output.is_null() || output.as_str() == Some(""))
    {
        return None;
    }
    let name = value.get("input")?.get("name")?.as_str()?;
    (!name.is_empty() && name.len() <= 128).then(|| name.into())
}

/// Normalized official Codex/OpenCode tool frames retain full result bytes.
/// Claude observes the raw matching result before its bounded transcript copy.
pub(crate) fn completed_tool_transcript(
    provider: &str,
    kind: crate::terminal::TerminalOutputKind,
    bytes: &[u8],
) -> Option<SkillToolDeliveryAcknowledgement> {
    if kind != crate::terminal::TerminalOutputKind::ProviderTool {
        return None;
    }
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if value.get("status").and_then(Value::as_str) != Some("completed")
        || value
            .get("error")
            .is_some_and(|error| !error.is_null() && error.as_str() != Some(""))
    {
        return None;
    }
    let raw_tool = value.get("tool")?.as_str()?;
    let raw_input = value.get("input")?;
    let unwrapped;
    let (tool, input) = if raw_tool == "call_mcp_tool" {
        if raw_input.get("ServerName").and_then(Value::as_str) != Some("chariox") {
            return None;
        }
        let target = raw_input
            .get("ToolName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())?;
        unwrapped = match raw_input
            .get("Arguments")
            .or_else(|| raw_input.get("arguments"))
        {
            Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).ok()?,
            Some(args) => args.clone(),
            None => Value::Object(Default::default()),
        };
        (target, &unwrapped)
    } else if provider == "codex" {
        if value.get("title").and_then(Value::as_str) != Some("chariox") {
            return None;
        }
        (raw_tool, raw_input)
    } else if !raw_tool.starts_with("chariox.")
        && !raw_tool.starts_with("chariox_")
        && !raw_tool.starts_with("mcp_chariox_")
        && !raw_tool.starts_with("mcp__chariox__")
    {
        return None;
    } else {
        (raw_tool, raw_input)
    };
    completed_skill_tool(tool, input, value.get("output")?)
}

fn delivered_body(value: &Value, depth: u8) -> Option<(String, String)> {
    if depth > 4 || value.get("isError").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    if value.get("kind").and_then(Value::as_str) == Some("loaded")
        && value
            .get("body")
            .and_then(Value::as_str)
            .is_some_and(|body| !body.is_empty())
    {
        let skill_id = value.get("skill_id")?.as_str()?;
        let digest = value.get("digest")?.as_str()?;
        return (!skill_id.is_empty()
            && skill_id.len() <= 128
            && digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
        .then(|| (skill_id.into(), digest.into()));
    }
    if let Some(content) = value
        .get("structuredContent")
        .filter(|content| !content.is_null())
    {
        return delivered_body(content, depth + 1);
    }
    if let Some(text) = value.as_str() {
        let content: Value = serde_json::from_str(text).ok()?;
        return delivered_body(&content, depth + 1);
    }
    let blocks = value
        .as_array()
        .or_else(|| value.get("content")?.as_array())?;
    // The ordinary MCP response contains one JSON text block. Do not treat
    // arbitrary later text as a successful replacement for an error/other result.
    let text = blocks
        .iter()
        .find(|block| block.get("type").and_then(Value::as_str) == Some("text"))?
        .get("text")?
        .as_str()?;
    delivered_body(&Value::String(text.into()), depth + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn body() -> Value {
        json!({"kind":"loaded","skill_id":"skill-1","digest":"a".repeat(64),"body":"exact reviewed instructions","root":"/owned/skill-1/digest","files":[]})
    }
    #[test]
    fn skill_tool_ack_reads_official_mcp_and_claude_results_before_display_truncation() {
        let args = json!({"origin_prompt_id":"turn-1","skill_id":"skill-1"});
        for output in [
            body(),
            Value::String(body().to_string()),
            json!({"structuredContent":body(),"isError":false}),
            json!({"content":[{"type":"text","text":body().to_string()}]}),
            // Real Codex MCP results include an explicit null structuredContent.
            json!({"_meta":null,"structuredContent":null,"content":[{"type":"text","text":body().to_string()}]}),
            json!([{"type":"text","text":body().to_string()}]),
        ] {
            let receipt = completed_skill_tool("mcp__chariox__load_skill", &args, &output).unwrap();
            assert_eq!(receipt.prompt_id, "turn-1");
            assert_eq!(receipt.skill_id, "skill-1");
            assert_eq!(receipt.digest, "a".repeat(64));
        }
    }
    #[test]
    fn opencode_native_skill_tool_settles_by_name_only_when_completed() {
        use crate::terminal::TerminalOutputKind::{ProviderOutput, ProviderTool};
        let frame = |value: Value| serde_json::to_vec(&value).unwrap();
        let loaded = json!({"tool":"skill","status":"completed","input":{"name":"house-review"},
            "output":"<skill_content name=\"house-review\">Review.</skill_content>"});
        assert_eq!(
            completed_native_skill_tool(ProviderTool, &frame(loaded.clone())).as_deref(),
            Some("house-review")
        );
        assert_eq!(
            completed_native_skill_tool(ProviderOutput, &frame(loaded)),
            None
        );
        for refused in [
            json!({"tool":"skill","status":"running","input":{"name":"house-review"},"output":""}),
            json!({"tool":"skill","status":"completed","input":{"name":"house-review"},"output":"x","error":"denied"}),
            json!({"tool":"skill","status":"completed","input":{"name":"house-review"},"output":""}),
            json!({"tool":"read","status":"completed","input":{"name":"house-review"},"output":"x"}),
        ] {
            assert_eq!(
                completed_native_skill_tool(ProviderTool, &frame(refused)),
                None
            );
        }
    }
    #[test]
    fn skill_tool_ack_refuses_invocation_failure_and_forged_explicit() {
        let args = json!({"origin_prompt_id":"turn-1","skill_id":"skill-1"});
        for output in [
            json!({"kind":"page","skills":[]}),
            json!({"isError":true,"structuredContent":body()}),
            Value::Null,
            json!({"content":[{"type":"text","text":"tool failed"},{"type":"text","text":body().to_string()}]}),
        ] {
            assert!(completed_skill_tool("load_skill", &args, &output).is_none());
        }
        assert!(completed_skill_tool("other.load_skill", &args, &body()).is_none());
        assert!(
            completed_skill_tool("load_skill", &json!({"skill_id":"skill-1"}), &body()).is_none()
        );
        assert!(completed_skill_tool(
            "load_skill",
            &json!({"skill_id":"skill-1","origin_prompt_id":"turn-1","explicit":true}),
            &body()
        )
        .is_none());
    }
    #[test]
    fn skill_tool_transcript_ack_rejects_prose_failure_and_foreign_mcp_servers() {
        use crate::terminal::TerminalOutputKind;
        let mut value = json!({"id":"call-1","tool":"chariox.load_skill","title":"chariox","status":"completed","input":{"origin_prompt_id":"turn-1","skill_id":"skill-1"},"output":body().to_string()});
        assert!(completed_tool_transcript(
            "codex",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&value).unwrap()
        )
        .is_some());
        assert!(completed_tool_transcript(
            "opencode",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&value).unwrap()
        )
        .is_some());
        assert!(completed_tool_transcript(
            "codex",
            TerminalOutputKind::ProviderOutput,
            &serde_json::to_vec(&value).unwrap()
        )
        .is_none());
        value["title"] = json!("foreign");
        assert!(completed_tool_transcript(
            "codex",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&value).unwrap()
        )
        .is_none());
        value["title"] = json!("chariox");
        value["status"] = json!("running");
        assert!(completed_tool_transcript(
            "codex",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&value).unwrap()
        )
        .is_none());
        value["status"] = json!("completed");
        value["error"] = json!("denied");
        assert!(completed_tool_transcript(
            "codex",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&value).unwrap()
        )
        .is_none());

        let agy_value = json!({
            "id": "call-agy-1",
            "tool": "mcp_chariox_chariox_load_skill",
            "title": "chariox_load_skill",
            "status": "completed",
            "input": {"origin_prompt_id": "turn-1", "skill_id": "skill-1"},
            "output": body().to_string(),
        });
        assert!(completed_tool_transcript(
            "antigravity",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&agy_value).unwrap()
        )
        .is_some());

        let agy_lazy = json!({
            "id": "call-agy-lazy-1",
            "tool": "call_mcp_tool",
            "title": "call_mcp_tool",
            "status": "completed",
            "input": {
                "ServerName": "chariox",
                "ToolName": "chariox_load_skill",
                "Arguments": {"origin_prompt_id": "turn-1", "skill_id": "skill-1"}
            },
            "output": body().to_string(),
        });
        assert!(completed_tool_transcript(
            "antigravity",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&agy_lazy).unwrap()
        )
        .is_some());

        let agy_lazy_foreign = json!({
            "id": "call-agy-lazy-2",
            "tool": "call_mcp_tool",
            "title": "call_mcp_tool",
            "status": "completed",
            "input": {
                "ServerName": "github",
                "ToolName": "chariox_load_skill",
                "Arguments": {"origin_prompt_id": "turn-1", "skill_id": "skill-1"}
            },
            "output": body().to_string(),
        });
        assert!(completed_tool_transcript(
            "antigravity",
            TerminalOutputKind::ProviderTool,
            &serde_json::to_vec(&agy_lazy_foreign).unwrap()
        )
        .is_none());
    }
}
