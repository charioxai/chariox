//! OpenCode transcript and status rendering.

use crate::extension::RemoteExtensionManifest;
use crate::provider::opencode_client::{OpenCodePart, OpenCodeToolAttachment};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct ToolTranscriptUpdate {
    pub(super) id: String,
    pub(super) tool: String,
    pub(super) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) started_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) finished_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) input: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) raw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) placement: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) authority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) execution_location: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) images_omitted: Option<usize>,
}

fn bounded_attachment_images(attachments: &[OpenCodeToolAttachment]) -> (Vec<String>, usize) {
    let blocks: Vec<serde_json::Value> = attachments
        .iter()
        .filter_map(|attachment| {
            if attachment.kind != "file" {
                return None;
            }
            let rest = attachment.url.trim().strip_prefix("data:")?;
            let (url_mime, data) = rest.split_once(";base64,")?;
            let mime = if attachment.mime.trim().is_empty() {
                url_mime.trim()
            } else {
                attachment.mime.trim()
            };
            if !url_mime.trim().eq_ignore_ascii_case(mime) {
                return None;
            }
            Some(serde_json::json!({
                "type": "image",
                "mimeType": mime,
                "data": data,
            }))
        })
        .collect();
    if blocks.is_empty() {
        return (Vec::new(), 0);
    }
    crate::provider::bounded_result_images(Some(&serde_json::Value::Array(blocks)))
}

pub(super) fn render_tool_transcript_update(
    part: &OpenCodePart,
    remote_extension_manifest: &RemoteExtensionManifest,
) -> String {
    let tool_name = if part.tool.is_empty() {
        "tool"
    } else {
        part.tool.as_str()
    };
    let status = part
        .state
        .as_ref()
        .map(|state| state.status.as_str())
        .filter(|status: &&str| !status.is_empty())
        .unwrap_or("updated");
    let rendered_text = (!part.text.trim().is_empty()).then(|| part.text.trim().to_string());
    let input = part.state.as_ref().and_then(|state| {
        (!state.input.is_null() && !is_empty_json_value(&state.input)).then(|| state.input.clone())
    });
    let output = part
        .state
        .as_ref()
        .and_then(|state| non_empty(state.output.as_str()).map(str::to_string))
        .or_else(|| tool_metadata_field(part, &["output", "stdout"]));
    let description = tool_metadata_field(part, &["description"]);
    let title = part
        .state
        .as_ref()
        .and_then(|state| non_empty(state.title.as_str()).map(str::to_string));
    let error = part
        .state
        .as_ref()
        .and_then(|state| non_empty(state.error.as_str()).map(str::to_string));
    let raw = part
        .state
        .as_ref()
        .and_then(|state| non_empty(state.raw.as_str()))
        .map(render_tool_raw_detail)
        .filter(|value| {
            rendered_text.as_deref() != Some(value.as_str())
                && output.as_deref() != Some(value.as_str())
        });
    let is_home_proxy = remote_extension_manifest
        .home_proxy_tool(tool_name)
        .is_some();

    let (images, omitted) = part
        .state
        .as_ref()
        .map(|state| bounded_attachment_images(&state.attachments))
        .unwrap_or_default();
    let time = part.state.as_ref().and_then(|state| state.time.as_ref());
    serde_json::to_string(&ToolTranscriptUpdate {
        id: part.id.clone(),
        tool: tool_name.to_string(),
        status: status.to_string(),
        started_at_ms: time.and_then(|time| time.start),
        finished_at_ms: time.and_then(|time| time.end),
        title,
        description,
        text: rendered_text,
        input,
        output,
        error,
        raw,
        placement: is_home_proxy.then(|| "home-proxy".to_string()),
        authority: is_home_proxy.then(|| "home".to_string()),
        execution_location: is_home_proxy.then(|| "home".to_string()),
        images,
        images_omitted: (omitted > 0).then_some(omitted),
    })
    .unwrap_or_else(|_| {
        format!(
            "{{\"id\":{id:?},\"tool\":{tool:?},\"status\":{status:?}}}",
            id = part.id,
            tool = tool_name,
            status = status,
        )
    })
}

/// The row of a tool OpenCode never finished: a command whose process ended,
/// or any tool the abort of its session ended.
pub(super) fn render_stopped_tool_update(
    part_id: &str,
    tool: &str,
    input: serde_json::Value,
) -> String {
    let input = (!is_empty_json_value(&input)).then_some(input);
    let error = if tool == "bash" {
        super::stuck_tool::STOPPED_COMMAND
    } else {
        super::stuck_tool::STOPPED_TOOL
    };
    serde_json::to_string(&ToolTranscriptUpdate {
        id: part_id.to_string(),
        tool: tool.to_string(),
        status: "error".to_string(),
        // This synthetic row receives no provider timestamps. Leave them absent.
        started_at_ms: None,
        finished_at_ms: None,
        title: None,
        description: None,
        text: None,
        input,
        output: None,
        error: Some(error.to_string()),
        raw: None,
        placement: None,
        authority: None,
        execution_location: None,
        images: Vec::new(),
        images_omitted: None,
    })
    .expect("a tool row serializes")
}

pub(super) fn render_session_error_transcript_update(message: &str) -> String {
    let message = non_empty(message).unwrap_or("OpenCode reported an unknown session error.");
    format!("**OpenCode error**\n\n{message}")
}

fn non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn is_empty_json_value(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Array(items) => items.is_empty(),
        serde_json::Value::Object(items) => items.is_empty(),
        _ => false,
    }
}

fn tool_metadata_field(part: &OpenCodePart, keys: &[&str]) -> Option<String> {
    let metadata = part.state.as_ref()?.metadata.as_object()?;
    keys.iter().find_map(|key| {
        metadata
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .and_then(non_empty)
            .map(str::to_string)
    })
}

fn render_tool_raw_detail(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => serde_json::to_string_pretty(&value).unwrap_or_else(|_| raw.to_string()),
        Err(_) => raw.to_string(),
    }
}

pub(super) fn format_session_status(
    status: &crate::provider::opencode_client::OpenCodeSessionStatus,
) -> String {
    match status.kind.as_str() {
        "busy" => "OpenCode is thinking...".to_string(),
        "idle" => "OpenCode is idle.".to_string(),
        "retry" => {
            let mut text = match status
                .message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
            {
                Some(message) => format!("OpenCode retrying: {message}"),
                None => "OpenCode is retrying.".to_string(),
            };
            if let Some(attempt) = status.attempt {
                text.push_str(&format!(" Attempt {attempt}."));
            }
            if let Some(next) = status
                .next
                .and_then(|value| i64::try_from(value).ok())
                .and_then(chrono::DateTime::from_timestamp_millis)
            {
                text.push_str(&format!(
                    " Next retry: {}.",
                    next.format("%Y-%m-%d %H:%M:%S UTC")
                ));
            }
            text
        }
        "reconnecting" => crate::provider::provider_retry_status("OpenCode", None),
        other => format!("OpenCode status: {other}"),
    }
}

pub(super) fn session_status_merge_key(kind: &str) -> &'static str {
    if is_connection_retry_status(kind) {
        crate::provider::PROVIDER_CONNECTION_RETRY_MERGE_KEY
    } else {
        "__provider_status__"
    }
}

fn is_connection_retry_status(kind: &str) -> bool {
    matches!(kind, "retry" | "reconnecting")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tool_update_keeps_only_the_providers_own_start_and_completion_times() {
        {
            // A tool update keeps its provider start and part completion times.
            let part = serde_json::from_value(serde_json::json!({
                "id": "timed-tool", "type": "tool", "tool": "bash",
                "state": {"status": "completed", "time": {"start": 1234, "end": 5678}}
            }))
            .unwrap();
            let rendered = super::render_tool_transcript_update(
                &part,
                &crate::extension::RemoteExtensionManifest::default(),
            );
            let update: super::ToolTranscriptUpdate = serde_json::from_str(&rendered).unwrap();
            assert_eq!(update.started_at_ms, Some(1234));
            assert_eq!(update.finished_at_ms, Some(5678));
            assert_eq!(update.status, "completed");
        }
        {
            // An errored tool update keeps its provider start and completion times.
            let part = serde_json::from_value(serde_json::json!({
                "id": "failed-tool", "type": "tool", "tool": "bash",
                "state": {"status": "error", "error": "command failed",
                    "time": {"start": 1234, "end": 5678}}
            }))
            .unwrap();
            let rendered = super::render_tool_transcript_update(
                &part,
                &crate::extension::RemoteExtensionManifest::default(),
            );
            let update: super::ToolTranscriptUpdate = serde_json::from_str(&rendered).unwrap();
            assert_eq!(update.started_at_ms, Some(1234));
            assert_eq!(update.finished_at_ms, Some(5678));
            assert_eq!(update.status, "error");
            assert_eq!(update.error.as_deref(), Some("command failed"));
        }
        {
            // A running tool does not invent completion from a part level time.
            let part = serde_json::from_value(serde_json::json!({
                "id": "running-tool", "type": "tool", "tool": "bash",
                "state": {"status": "running", "time": {"start": 1234}},
                "time": {"end": 9999}
            }))
            .unwrap();
            let rendered = super::render_tool_transcript_update(
                &part,
                &crate::extension::RemoteExtensionManifest::default(),
            );
            let update: super::ToolTranscriptUpdate = serde_json::from_str(&rendered).unwrap();
            assert_eq!(update.started_at_ms, Some(1234));
            assert_eq!(update.finished_at_ms, None);
            assert_eq!(update.status, "running");
        }
    }

    #[test]
    fn a_synthetic_stopped_row_does_not_invent_provider_timestamps() {
        let input = serde_json::json!({"command": "sleep 30"});
        let rendered = super::render_stopped_tool_update("stopped-tool", "bash", input.clone());
        let update: serde_json::Value = serde_json::from_str(&rendered).unwrap();
        assert_eq!(update["id"], "stopped-tool");
        assert_eq!(update["status"], "error");
        assert_eq!(update["input"], input);
        assert_eq!(update["error"], super::super::stuck_tool::STOPPED_COMMAND);
        assert!(update.get("started_at_ms").is_none());
        assert!(update.get("finished_at_ms").is_none());
    }

    #[test]
    fn retry_without_a_reason_does_not_invent_a_connection_failure() {
        assert_eq!(
            super::format_session_status(&"retry".into()),
            "OpenCode is retrying."
        );
        assert_eq!(
            super::format_session_status(&"reconnecting".into()),
            "OpenCode connection interrupted — retrying."
        );
    }

    #[test]
    fn retry_and_reconnecting_statuses_use_the_structured_retry_key() {
        for status in ["retry", "reconnecting"] {
            assert_eq!(
                super::session_status_merge_key(status),
                crate::provider::PROVIDER_CONNECTION_RETRY_MERGE_KEY,
            );
        }
        assert_eq!(
            super::session_status_merge_key("busy"),
            "__provider_status__"
        );
    }

    #[test]
    fn opencode_tool_screenshot_attachments_render_bounded_images() {
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
        let data_url = format!("data:image/png;base64,{png_b64}");
        let part = serde_json::from_value(serde_json::json!({
            "id": "kb-shot-opencode-1",
            "type": "tool",
            "tool": "chariox_chariox_kernel_browser",
            "state": {
                "status": "completed",
                "input": { "command": { "op": "screenshot", "tab_id": "host-tab-1", "generation": 1 } },
                "output": "{\"document_id\":\"DOC1\",\"generation\":1,\"height\":800,\"mime_type\":\"image/png\",\"protected_regions\":[],\"tab_id\":\"host-tab-1\",\"width\":1280}",
                "attachments": [
                    { "type": "file", "mime": "image/png", "url": data_url },
                    { "type": "file", "mime": "text/plain", "url": "data:text/plain;base64,aGVsbG8=" },
                    { "type": "file", "mime": "image/png", "url": "https://example.com/nope.png" }
                ]
            }
        }))
        .unwrap();
        let rendered = super::render_tool_transcript_update(
            &part,
            &crate::extension::RemoteExtensionManifest::default(),
        );
        let value: serde_json::Value = serde_json::from_str(&rendered).unwrap();
        assert_eq!(value["images"], serde_json::json!([data_url]));
        assert!(value.get("images_omitted").is_none());

        // Oversized (> 512 KiB base64) and > 4 image attachments are counted in images_omitted.
        let huge_url = format!("data:image/png;base64,{}", "A".repeat(512 * 1024 + 4));
        let many_part = serde_json::from_value(serde_json::json!({
            "id": "kb-shot-opencode-2",
            "type": "tool",
            "tool": "chariox_chariox_kernel_browser",
            "state": {
                "status": "completed",
                "attachments": [
                    { "type": "file", "mime": "image/png", "url": data_url },
                    { "type": "file", "mime": "image/jpeg", "url": format!("data:image/jpeg;base64,{png_b64}") },
                    { "type": "file", "mime": "image/gif", "url": format!("data:image/gif;base64,{png_b64}") },
                    { "type": "file", "mime": "image/webp", "url": format!("data:image/webp;base64,{png_b64}") },
                    { "type": "file", "mime": "image/png", "url": data_url },
                    { "type": "file", "mime": "image/png", "url": huge_url }
                ]
            }
        }))
        .unwrap();
        let many_rendered = super::render_tool_transcript_update(
            &many_part,
            &crate::extension::RemoteExtensionManifest::default(),
        );
        let many_value: serde_json::Value = serde_json::from_str(&many_rendered).unwrap();
        assert_eq!(many_value["images"].as_array().map(Vec::len), Some(4));
        assert_eq!(many_value["images_omitted"], serde_json::json!(2));
    }
}
