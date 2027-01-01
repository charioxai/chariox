//! OpenCode message, part, and token contracts.

use serde::Deserialize;
use serde_json::Value;

/// OpenCode's message for an error object (`name` and `data`), framed with the
/// code its name and HTTP status give, the way Codex errors are.
pub fn opencode_error_text(error: &Value, message: &str) -> String {
    let status = error
        .get("data")
        .and_then(|data| data.get("statusCode"))
        .and_then(Value::as_u64);
    let code = match (error.get("name").and_then(Value::as_str), status) {
        (Some("ProviderAuthError"), _) => "provider_auth_error",
        (Some("MessageAbortedError"), _) => "message_aborted",
        (Some("ContextOverflowError"), _) => "context_window_exceeded",
        (Some("CompactionError"), _) => "compaction_failed",
        (Some("MessageOutputLengthError"), _) => "max_output_tokens",
        (Some("APIError"), Some(408)) => "http_status_408",
        (Some("APIError"), Some(401)) => "unauthorized",
        (Some("APIError"), Some(429)) => "rate_limit_exceeded",
        (Some("APIError"), Some(503 | 529)) => "server_overloaded",
        (Some("APIError"), Some(500..=599)) => "internal_server_error",
        (Some("APIError"), _) => "other",
        _ => return message.to_string(),
    };
    crate::provider::provider_coded_failure_text("OpenCode", code, message)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpenCodeMessage {
    pub info: OpenCodeMessageInfo,
    #[serde(default)]
    pub parts: Vec<OpenCodePart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpenCodeMessageInfo {
    pub id: String,
    #[serde(rename = "sessionID")]
    pub session_id: String,
    pub role: String,
    #[serde(rename = "parentID", default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub finish: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(rename = "providerID", default)]
    pub provider_id: Option<String>,
    #[serde(rename = "modelID", default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub model: Option<OpenCodeSelectedModel>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub tokens: OpenCodeMessageTokens,
    #[serde(default)]
    pub time: OpenCodeMessageTime,
}

impl OpenCodeMessageInfo {
    pub fn terminal_error_message(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        error
            .get("data")
            .and_then(|value| value.get("message"))
            .and_then(Value::as_str)
            .or_else(|| error.get("message").and_then(Value::as_str))
            .map(|message| opencode_error_text(error, message))
            .or_else(|| error.as_str().map(str::to_string))
            .or_else(|| Some("OpenCode reported an unknown assistant error".to_string()))
    }

    pub fn is_terminal_assistant_completion(&self) -> bool {
        if self.error.is_some() {
            return true;
        }
        self.time.completed.is_some()
            && self
                .finish
                .as_deref()
                .is_some_and(|finish| finish != "tool-calls" && finish != "unknown")
    }

    pub fn resolved_model(&self) -> Option<String> {
        if let (Some(provider_id), Some(model_id)) =
            (self.provider_id.as_deref(), self.model_id.as_deref())
        {
            return Some(format!("{provider_id}/{model_id}"));
        }

        self.model
            .as_ref()
            .map(|model| format!("{}/{}", model.provider_id, model.model_id))
    }

    pub fn resolved_variant(&self) -> Option<String> {
        self.variant
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    pub fn total_tokens(&self) -> u64 {
        self.tokens.total()
    }

    pub fn model_turn_usage(&self) -> Option<crate::provider::ModelTurnUsage> {
        if self.role != "assistant" || self.tokens.total() == 0 {
            return None;
        }
        let model = self.resolved_model()?;
        let input_tokens = self
            .tokens
            .input
            .saturating_add(self.tokens.cache.read)
            .saturating_add(self.tokens.cache.write);
        let output_tokens = self.tokens.output.saturating_add(self.tokens.reasoning);
        Some(crate::provider::ModelTurnUsage {
            model,
            tokens: crate::provider::ModelTokenCounts {
                input_tokens,
                output_tokens,
                cached_input_tokens: self.tokens.cache.read,
                cache_write_input_tokens: self.tokens.cache.write,
            },
        })
    }

    pub fn context_tokens_breakdown(&self) -> Option<crate::provider::ProviderContextTokens> {
        if self.role != "assistant" {
            return None;
        }
        let kept = self.tokens.cache.reported_read;
        let new = match (self.tokens.reported_input, self.tokens.cache.reported_write) {
            (Some(base), Some(write)) => base.checked_add(write),
            (Some(base), None) if kept.is_some() => Some(base),
            _ => None,
        };
        let breakdown = crate::provider::ProviderContextTokens { kept, new };
        breakdown.has_any().then_some(breakdown)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenCodeMessageTokens {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache: OpenCodeMessageCacheTokens,
    pub reported_input: Option<u64>,
}

impl<'de> Deserialize<'de> for OpenCodeMessageTokens {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawTokens {
            #[serde(default)]
            input: Option<u64>,
            #[serde(default)]
            output: u64,
            #[serde(default)]
            reasoning: u64,
            #[serde(default)]
            cache: OpenCodeMessageCacheTokens,
        }
        let raw = RawTokens::deserialize(deserializer)?;
        Ok(Self {
            input: raw.input.unwrap_or_default(),
            output: raw.output,
            reasoning: raw.reasoning,
            cache: raw.cache,
            reported_input: raw.input,
        })
    }
}

impl OpenCodeMessageTokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.reasoning + self.cache.read + self.cache.write
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenCodeMessageCacheTokens {
    pub read: u64,
    pub write: u64,
    pub reported_read: Option<u64>,
    pub reported_write: Option<u64>,
}

impl<'de> Deserialize<'de> for OpenCodeMessageCacheTokens {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawCache {
            #[serde(default)]
            read: Option<u64>,
            #[serde(default)]
            write: Option<u64>,
        }
        let raw = RawCache::deserialize(deserializer)?;
        Ok(Self {
            read: raw.read.unwrap_or_default(),
            write: raw.write.unwrap_or_default(),
            reported_read: raw.read,
            reported_write: raw.write,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpenCodeSelectedModel {
    #[serde(rename = "providerID")]
    pub provider_id: String,
    #[serde(rename = "modelID")]
    pub model_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OpenCodeMessageTime {
    #[serde(default)]
    pub completed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpenCodePart {
    pub id: String,
    #[serde(rename = "sessionID", default)]
    pub session_id: String,
    #[serde(rename = "messageID", default)]
    pub message_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub state: Option<OpenCodeToolState>,
    #[serde(default)]
    pub time: Option<OpenCodePartTime>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OpenCodeToolAttachment {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OpenCodeToolState {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub input: serde_json::Value,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub metadata: serde_json::Value,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub raw: String,
    #[serde(default)]
    pub time: Option<OpenCodeToolTime>,
    #[serde(default)]
    pub attachments: Vec<OpenCodeToolAttachment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OpenCodeToolTime {
    /// When OpenCode started the tool, in milliseconds since the epoch.
    #[serde(default)]
    pub start: Option<u64>,
    #[serde(default)]
    pub end: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OpenCodePartTime {
    #[serde(default)]
    pub end: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::OpenCodeMessageInfo;
    use crate::provider::ProviderContextTokens;

    #[test]
    fn opencode_context_breakdown_distinguishes_reported_zero_from_missing_cache() {
        let reported: OpenCodeMessageInfo = serde_json::from_value(serde_json::json!({
            "id": "msg-1",
            "sessionID": "ses-1",
            "role": "assistant",
            "tokens": { "input": 25, "output": 10, "cache": { "read": 0, "write": 100 } }
        }))
        .unwrap();
        assert_eq!(
            reported.context_tokens_breakdown(),
            Some(ProviderContextTokens {
                kept: Some(0),
                new: Some(125),
            })
        );

        let omitted: OpenCodeMessageInfo = serde_json::from_value(serde_json::json!({
            "id": "msg-2",
            "sessionID": "ses-1",
            "role": "assistant",
            "tokens": { "input": 25, "output": 10 }
        }))
        .unwrap();
        assert_eq!(omitted.context_tokens_breakdown(), None);
    }
}
