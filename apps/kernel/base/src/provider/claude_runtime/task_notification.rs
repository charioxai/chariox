//! Completion notifications from Claude's stream and native transcript share the same task IDs.
use serde_json::Value;

/// Provenance of a Claude `user` transcript record or `UserPromptSubmit` hook event.
///
/// Recorded Claude CLI transcripts (confirmed on Claude `2.1.296`, e.g.
/// `claude-2.1.296-background-commands.jsonl` and `claude-helper-interim-notification.jsonl`)
/// mark provider-generated background task notifications with
/// `"origin": {"kind": "task-notification", ...}` and `"turnOrigin": "task_notification"`
/// (alongside `"promptSource": "system"`), whereas person-authored turns carry
/// `"origin": {"kind": "human"}` / `"promptSource": "typed"` / `"turnOrigin": "human"`
/// (native TUI) or `"promptSource": "sdk"` / `"turnOrigin": "sdk"` (Chariox SDK).
///
/// Older Claude versions omit these origin fields (`Unknown`), keeping existing
/// text-envelope fallback behaviour without guessing wider.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClaudeUserTurnOrigin {
    /// Explicitly originated by a person (human TUI or SDK). Never dropped or
    /// treated as provider control regardless of its text.
    Person,
    /// Explicitly originated by Claude as a background task notification.
    /// Never shown as a person bubble.
    TaskNotification,
    /// Record carries no origin fields (older Claude CLI or minimal fixture).
    #[default]
    Unknown,
}

/// Decides whether a Claude `user` JSONL record or `UserPromptSubmit` hook event
/// originated from a person (`Person`), from Claude's background task notifier
/// (`TaskNotification`), or carries no origin fields (`Unknown`).
///
/// Strictly inspects provenance fields — never text alone — and does not match
/// bare `promptSource: "system"` without a task-notification origin, so other
/// system-sourced messages are not silently hidden.
pub fn claude_user_turn_origin(value: &Value) -> ClaudeUserTurnOrigin {
    let origin_kind = value
        .get("origin")
        .and_then(|origin| origin.get("kind"))
        .and_then(Value::as_str);
    let turn_origin = value
        .get("turnOrigin")
        .or_else(|| value.get("turn_origin"))
        .and_then(Value::as_str);
    let prompt_source = value
        .get("promptSource")
        .or_else(|| value.get("prompt_source"))
        .and_then(Value::as_str);

    if matches!(origin_kind, Some("task-notification"))
        || matches!(turn_origin, Some("task_notification" | "task-notification"))
    {
        return ClaudeUserTurnOrigin::TaskNotification;
    }
    if matches!(origin_kind, Some("human"))
        || matches!(turn_origin, Some("human" | "sdk"))
        || matches!(prompt_source, Some("typed" | "sdk"))
    {
        return ClaudeUserTurnOrigin::Person;
    }
    ClaudeUserTurnOrigin::Unknown
}

/// Whether `text` is a complete `<task-notification>...</task-notification>`
/// envelope, optionally preceded by Claude's nested-background preamble
/// `[SYSTEM NOTIFICATION - NOT USER INPUT]`.
pub fn is_claude_task_notification_envelope(text: &str) -> bool {
    let trimmed = text.trim();
    let body = if let Some(rest) = trimmed.strip_prefix("[SYSTEM NOTIFICATION - NOT USER INPUT]") {
        rest.trim_start()
    } else {
        trimmed
    };
    body.starts_with("<task-notification>") && body.ends_with("</task-notification>")
}

#[derive(Clone, Copy)]
pub struct BackgroundTaskEnd<'a> {
    pub tool_use_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
}

fn terminal(status: Option<&str>) -> bool {
    matches!(status, Some("completed" | "failed" | "killed" | "stopped"))
}

pub fn finished_background_task(value: &Value) -> Option<BackgroundTaskEnd<'_>> {
    let kind = value.get("type")?.as_str()?;
    if kind == "system" && value.get("subtype")?.as_str()? == "task_notification" {
        return terminal(value.get("status").and_then(Value::as_str)).then(|| BackgroundTaskEnd {
            tool_use_id: value.get("tool_use_id").and_then(Value::as_str),
            task_id: value.get("task_id").and_then(Value::as_str),
        });
    }
    let content = match kind {
        "queue-operation" => value.get("content")?,
        "user" => value.get("message")?.get("content")?,
        _ => return None,
    };
    let text = content.as_str().or_else(|| {
        let block = content.as_array()?.first()?;
        if block.get("type")?.as_str()? != "text" {
            return None;
        }
        block.get("text")?.as_str()
    })?;
    finished_background_task_text(text)
}

pub fn finished_background_task_text(text: &str) -> Option<BackgroundTaskEnd<'_>> {
    let text = text.trim_start();
    // Nested background command notifications carry this provider-written preamble.
    let notification = if text.starts_with("[SYSTEM NOTIFICATION - NOT USER INPUT]") {
        text.split_once("<task-notification>")?.1
    } else {
        text.strip_prefix("<task-notification>")?
    };
    let tag = |name: &str| {
        let open = format!("<{name}>");
        let close = format!("</{name}>");
        let rest = notification.split_once(open.as_str())?.1;
        Some(rest.split_once(close.as_str())?.0.trim())
    };
    // A helper that stopped with background work of its own still running reports `completed`
    // with this note; the same task id notifies again when that work ends.
    let interim = tag("note").is_some_and(|note| note.contains("may be interim"));
    (terminal(tag("status")) && !interim).then(|| BackgroundTaskEnd {
        tool_use_id: tag("tool-use-id"),
        task_id: tag("task-id"),
    })
}
