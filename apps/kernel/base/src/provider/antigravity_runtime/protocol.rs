use std::path::Path;

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::AgentExecutionMode;
use crate::session::PromptAttachment;

use super::process::write_json_line;
use super::state::AntigravityRuntimeState;

pub fn send_request(
    state: &mut AntigravityRuntimeState,
    method: &str,
    params: Value,
) -> Result<u64, DaemonError> {
    let id = state.allocate_request_id();
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    write_json_line(&mut state.stdin, &payload)?;
    Ok(id)
}

pub fn send_notification(
    state: &mut AntigravityRuntimeState,
    method: &str,
    params: Value,
) -> Result<(), DaemonError> {
    let payload = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    });
    write_json_line(&mut state.stdin, &payload)
}

pub fn send_response(
    state: &mut AntigravityRuntimeState,
    request_id: &Value,
    result: Value,
) -> Result<(), DaemonError> {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "result": result,
    });
    write_json_line(&mut state.stdin, &payload)
}

pub fn normalize_antigravity_model(model: &str) -> Option<String> {
    let trimmed = model.trim();
    let stripped = trimmed
        .strip_prefix("antigravity/")
        .or_else(|| trimmed.strip_prefix("agy/"))
        .unwrap_or(trimmed);
    if stripped.is_empty() || stripped.eq_ignore_ascii_case("default") {
        None
    } else {
        Some(stripped.to_string())
    }
}

pub fn normalize_antigravity_variant(variant: Option<&str>) -> Option<String> {
    variant
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("default"))
        .map(|value| value.to_ascii_lowercase())
}

pub fn antigravity_mode_for_execution_mode(mode: AgentExecutionMode) -> &'static str {
    match mode {
        AgentExecutionMode::Plan => "plan",
        AgentExecutionMode::Build => "default",
    }
}

pub fn build_prompt_blocks(
    visible_prompt: &str,
    inline_hidden_context: Option<&str>,
    attachments: &[PromptAttachment],
    attachment_root: Option<&Path>,
) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut text = String::new();
    if let Some(hidden) = inline_hidden_context
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        text.push_str("<system_context>\n");
        text.push_str(hidden);
        text.push_str("\n</system_context>\n\n");
    }
    text.push_str(visible_prompt);
    if !text.trim().is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }

    let mut budget = crate::provider::prompt_attachments::InlineTextBudget::new(attachment_root);
    for attachment in attachments {
        blocks.extend(attachment_blocks(attachment, &mut budget));
    }

    if blocks.is_empty() {
        blocks.push(json!({ "type": "text", "text": "" }));
    }
    blocks
}

fn attachment_blocks(
    attachment: &PromptAttachment,
    budget: &mut crate::provider::prompt_attachments::InlineTextBudget<'_>,
) -> Vec<Value> {
    let mime = attachment.mime();
    if let Some(data) = attachment.contents_base64() {
        if crate::provider::prompt_attachments::is_picture_attachment(attachment) {
            return vec![json!({
                "type": "image",
                "mimeType": mime,
                "data": data,
            })];
        }
        if crate::provider::prompt_attachments::is_audio_attachment(attachment) {
            return vec![json!({
                "type": "audio",
                "mimeType": mime,
                "data": data,
            })];
        }
    }
    let inline_text = budget.take_text(attachment);
    vec![json!({
        "type": "text",
        "text": crate::provider::prompt_attachments::format_file_attachment_with_inline_text(
            attachment,
            inline_text.as_deref(),
        ),
    })]
}

pub fn supports_system_prompt_append(init_result: &Value) -> bool {
    init_result
        .get("agentCapabilities")
        .and_then(|caps| caps.get("_meta"))
        .and_then(|meta| meta.get("antigravity"))
        .and_then(|ag| ag.get("systemPrompt"))
        .and_then(|sp| sp.get("append"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn current_config_value(
    config_options: Option<&[Value]>,
    id_or_category: &str,
) -> Option<String> {
    config_options?
        .iter()
        .find(|option| {
            option.get("id").and_then(Value::as_str) == Some(id_or_category)
                || option.get("category").and_then(Value::as_str) == Some(id_or_category)
        })
        .and_then(|option| option.get("currentValue"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}
