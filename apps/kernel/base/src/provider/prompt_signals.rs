// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::terminal::TerminalOutputKind;

use super::launch_contract::ProviderResumeState;
use super::runtime_run::ProviderRunTokenUsage;

pub const PROVIDER_CONNECTION_RETRY_MERGE_KEY: &str = "__provider_connection_retry__";

const CLAUDE_ROOT_YOLO_REFUSAL: &str =
    "--dangerously-skip-permissions cannot be used with root/sudo privileges";

#[derive(Debug, thiserror::Error)]
enum ProviderTerminalPermissionError {
    #[error(
        "Claude cannot run in automatic approval mode as the root user. Run Chariox as a normal user, or update Chariox."
    )]
    ClaudeRootYolo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderPromptChunk {
    pub kind: TerminalOutputKind,
    pub merge_key: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAssistantCompletion {
    pub message_id: String,
    pub completed_at_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProviderContextTokens {
    pub kept: Option<u64>,
    pub new: Option<u64>,
}

impl ProviderContextTokens {
    pub fn has_any(self) -> bool {
        self.kept.is_some() || self.new.is_some()
    }

    pub fn from_accounting(usage: crate::usage_accounting::Usage) -> Option<Self> {
        let kept = usage.cached_input;
        let new = usage
            .input
            .zip(usage.cached_input)
            .and_then(|(input, cached)| input.checked_sub(cached));
        let breakdown = Self { kept, new };
        breakdown.has_any().then_some(breakdown)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProviderPromptSignalBatch {
    /// Official completed instruction-tool responses; not transcript availability.
    pub skill_tool_delivery_acknowledgements: Vec<super::SkillToolDeliveryAcknowledgement>,
    /// Claude's prompt hook reported its additionalContext delivered to the model.
    pub hook_context_delivered: bool,
    /// When Claude's prompt hook finished delivering context (unix ms), when reported.
    pub hook_context_delivered_at_ms: Option<u64>,
    pub claude_notification_context: Option<ClaudeNotificationContext>,
    /// Claude streamed these native compactions, by the ID its transcript observer uses.
    pub native_compactions: Vec<String>,
    /// Native notifications consumed inside the current provider turn, without a new turn boundary.
    pub background_notifications: Vec<ProviderBackgroundNotification>,
    pub chunks: Vec<ProviderPromptChunk>,
    pub completions: Vec<ProviderAssistantCompletion>,
    pub prompt_completed: bool,
    pub terminal_failure: Option<String>,
    pub process_memory_limit_bytes: Option<u64>,
    pub process_outside_ended: bool,
    // Only provider-protocol error frames may become durable explicit-provider
    // termination evidence. PTY/stderr classifiers keep terminal_failure for
    // prompt settlement but must not be promoted across that trust boundary.
    pub explicit_provider_error: bool,
    /// How the turn ended when the kernel itself, not the harness's error
    /// text, knows why; it replaces classifying `terminal_failure`.
    pub turn_outcome: Option<crate::provider::TurnOutcome>,
    pub notices: Vec<String>,
    /// Diagnostic stderr / stdout-parse lines recorded for history and logs (`internal`), not user panes.
    pub internal_notices: Vec<String>,
    /// Provider-confirmed identity for this prompt's ledger, never runtime selection.
    pub accounting_model: Option<String>,
    pub resolved_model: Option<String>,
    pub resolved_model_source: Option<&'static str>,
    pub resolved_variant: Option<String>,
    pub resolved_usage_tokens_total: Option<u64>,
    pub resolved_usage: Option<ProviderRunTokenUsage>,
    /// Provider-reported per-turn/per-request split of kept (cached) vs new input context tokens.
    pub context_tokens_breakdown: Option<ProviderContextTokens>,
    pub model_usage: Vec<super::ModelTurnUsage>,
    pub account_usage: Option<crate::account_profile::ProviderAccountUsageSnapshot>,
    pub resolved_resume_state: Option<ProviderResumeState>,
    /// The model reasons without visible output; the provider's token estimate so far.
    pub thinking_tokens: Option<u64>,
    /// What this batch reports of a turn the provider runs with no prompt asking for it, such as
    /// Claude reporting a finished background command.
    pub provider_own_turn: ProviderOwnTurnSignal,
    /// The provider sent a live protocol update (e.g., usage, plan, or ACP session update)
    /// without emitting a visible transcript chunk.
    pub provider_activity: bool,
    /// The provider's API call failed and it is retrying (Claude `system/api_retry`), with the detail for logs.
    /// Not output: nothing reached the model. An agent on a call hands the call over at once (row 1273).
    pub provider_api_retry: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderBackgroundNotification {
    pub tool_use_id: Option<String>,
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeNotificationContext {
    pub request_id: String,
    pub deadline_ms: u64,
    pub ended_tool_use_id: Option<String>,
}

/// A batch's report of the provider's own turn: its start edge as well as its level, so a turn
/// that starts and ends within one batch is still seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProviderOwnTurnSignal {
    /// No own turn ran during the batch.
    #[default]
    None,
    /// An own turn runs at the end of the batch; it began in this batch or earlier.
    Running,
    /// An own turn began and ended within the batch.
    StartedAndEnded,
    /// The own turn that ran when the batch began ended in it.
    Ended,
}

impl ProviderPromptSignalBatch {
    /// The provider wrote something: text, a finished message, thinking progress, or a live protocol update.
    pub fn has_output(&self) -> bool {
        !self.chunks.is_empty()
            || !self.background_notifications.is_empty()
            || !self.completions.is_empty()
            || !self.notices.is_empty()
            || self.thinking_tokens.is_some()
            || self.provider_activity
            || self.prompt_completed
    }

    pub fn note_thinking(&mut self, tokens: u64) {
        self.thinking_tokens = Some(self.thinking_tokens.unwrap_or(0).max(tokens));
    }
}

pub fn provider_retry_status(provider: &str, detail: Option<&str>) -> String {
    let detail = detail
        .map(str::trim)
        .filter(|detail| !detail.is_empty())
        .map(|detail| format!(" ({detail})"))
        .unwrap_or_default();
    format!("{provider} connection interrupted — retrying{detail}.")
}

pub fn classify_provider_terminal_failure_text(adapter_key: &str, text: &str) -> Option<String> {
    super::provider_descriptor(adapter_key)?;
    if super::renewal_failure::renewal_failed(adapter_key, text) {
        let code = if super::renewal_failure::oauth_renewal_evidence(text) {
            "refresh_token_invalidated"
        } else {
            "provider_authentication_failed"
        };
        return Some(provider_coded_failure_text(
            "Provider",
            code,
            "Sign-in is no longer valid on this machine.",
        ));
    }
    if let Some(failure) = classify_provider_substitutable_failure_text(adapter_key, text) {
        return Some(failure);
    }
    let normalized = text.to_lowercase();
    if provider_normalized_text_reports_resource_limit(&normalized) {
        return Some(format!(
            "Provider reported a resource limit: {}",
            compact_provider_error_snippet(text)
        ));
    }
    if adapter_key == "claude"
        && normalized.contains("dangerously-skip-permissions")
        && normalized.contains("cannot be used with root/sudo privileges")
    {
        return Some(ProviderTerminalPermissionError::ClaudeRootYolo.to_string());
    }
    let fatal_model_error = normalized.contains("unsupported model")
        || normalized.contains("invalid model")
        || normalized.contains("model_not_found")
        || normalized.contains("model not found")
        || normalized.contains("model does not exist")
        || normalized.contains("model is not supported")
        || normalized.lines().any(|line| {
            line.contains("model")
                && (line.contains("http 400")
                    || line.contains("status 400")
                    || line.contains("400 bad request"))
        });
    if !fatal_model_error {
        return None;
    }
    Some(format!(
        "Provider reported a terminal model error: {}",
        compact_provider_error_snippet(text)
    ))
}

/// Classifies untrusted terminal output without treating ordinary assistant prose as a provider
/// failure. Structured provider error notifications use `classify_provider_terminal_failure_text`
/// directly because their provenance is already authoritative.
pub fn classify_provider_terminal_failure_output_text(
    adapter_key: &str,
    text: &str,
) -> Option<String> {
    find_provider_terminal_failure_output(adapter_key, text).map(|(_, message)| message)
}

pub fn find_provider_terminal_failure_output<'a>(
    adapter_key: &str,
    text: &'a str,
) -> Option<(&'a str, String)> {
    text.lines().find_map(|line| {
        let normalized = line.trim().to_lowercase();
        let exact_provider_dialog = adapter_key == "claude"
            && (claude_normalized_text_reports_resource_limit_dialog(&normalized)
                || normalized
                    .strip_prefix(CLAUDE_ROOT_YOLO_REFUSAL)
                    .is_some_and(|suffix| matches!(suffix, "" | " for security reasons")));
        if !provider_normalized_text_has_error_frame(&normalized) && !exact_provider_dialog {
            return None;
        }
        classify_provider_terminal_failure_text(adapter_key, line).map(|message| (line, message))
    })
}

/// A final error frame from a process that exited. Ordinary PTY output can
/// contain the conversation and must stay out of the turn's failure reason.
pub fn provider_exit_error_message(output: &str) -> Option<String> {
    provider_error_frame(output)
        .map(|message| super::termination::sanitize_provider_failure_message(&message))
}

pub fn provider_error_frame(output: &str) -> Option<String> {
    let output = super::termination::strip_terminal_sequences(output);
    output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| provider_normalized_text_has_error_frame(&line.to_ascii_lowercase()))
        .map(str::to_owned)
}

fn provider_normalized_text_has_error_frame(normalized: &str) -> bool {
    normalized.lines().any(|line| {
        let line = line.trim();
        line.starts_with("error:")
            || line.starts_with("error ")
            || line.starts_with("fatal:")
            || line.starts_with("fatal ")
            || line.starts_with("api error")
            || line.starts_with("codex error")
            || line.starts_with("opencode error")
            || line.starts_with("claude error")
            || line.starts_with("antigravity error")
            || (line.starts_with('{')
                && (line.contains("\"error\"") || line.contains("\"type\":\"error\"")))
    })
}

/// Only native failure hooks may supply this frame. Normal Stop output and transcript
/// prose are not failure signals, even if they contain identical words.
pub fn claude_native_stop_failure(event: &serde_json::Value) -> Option<String> {
    if event
        .get("hook_event_name")
        .and_then(serde_json::Value::as_str)
        != Some("StopFailure")
    {
        return None;
    }
    let error = event
        .get("error")
        .and_then(serde_json::Value::as_str)
        .filter(|code| {
            matches!(
                *code,
                "rate_limit"
                    | "billing_error"
                    | "authentication_failed"
                    | "oauth_org_not_allowed"
                    | "invalid_request"
                    | "model_not_found"
                    | "server_error"
                    | "max_output_tokens"
            )
        })
        .unwrap_or("unknown");
    let detail = ["last_assistant_message", "error_details"]
        .into_iter()
        .find_map(|key| {
            event
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .unwrap_or("Provider ended the turn with an API error");
    Some(format!("Claude StopFailure [{error}]: {detail}"))
}

pub fn classify_provider_substitutable_failure_text(
    adapter_key: &str,
    text: &str,
) -> Option<String> {
    // Prompt settlement receives the human-readable notice projected from the
    // authoritative provider failure. Remove only our exact framing so Claude's
    // anchored dialog matcher still recognizes the original limit response.
    let detail = text.trim();
    let detail = detail
        .strip_prefix("Provider prompt dispatch failed: ")
        .unwrap_or(detail);
    let detail = detail
        .strip_prefix("Provider reported a substitutable resource limit: ")
        .unwrap_or(detail);
    let normalized = detail.to_lowercase();
    let substitutable = match adapter_key {
        "codex" | "opencode" | "antigravity" => {
            provider_normalized_text_reports_resource_limit(&normalized)
        }
        "claude" => {
            claude_normalized_text_reports_resource_limit_dialog(&normalized)
                || normalized.starts_with("claude stopfailure [rate_limit]: ")
                || normalized.starts_with("claude stopfailure [billing_error]: ")
        }
        _ => false,
    };
    if !substitutable {
        return None;
    }
    Some(format!(
        "Provider reported a substitutable resource limit: {}",
        compact_provider_error_snippet(detail)
    ))
}

/// Kernel framing for a turn failure that carries the provider's structured
/// error code. Adapters build it only from protocol fields, never from
/// assistant text. Claude's native `StopFailure` frame has the same shape.
pub fn provider_coded_failure_text(provider: &str, code: &str, message: &str) -> String {
    format!("{provider} error [{code}]: {message}")
}

pub fn split_coded_failure(detail: &str) -> Option<(&str, &str, Option<bool>)> {
    [
        "Codex error [",
        "Claude StopFailure [",
        "OpenCode error [",
        "Antigravity error [",
        "Provider error [",
    ]
    .into_iter()
    .find_map(|prefix| {
        let (info, message) = detail.strip_prefix(prefix)?.split_once("]: ")?;
        let (code, retryable) = match info.split_once("; retryable=") {
            Some((code, "true")) => (code, Some(true)),
            Some((code, "false")) => (code, Some(false)),
            Some(_) => return None,
            None => (info, None),
        };
        (!code.is_empty()
            && code
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
        .then_some((code, message, retryable))
    })
}

/// A usage, quota, credit or rate limit in a provider's own words, including
/// Claude's limit dialogs.
pub fn text_reports_resource_limit(text: &str) -> bool {
    let normalized = text.to_lowercase();
    provider_normalized_text_reports_resource_limit(&normalized)
        || claude_normalized_text_reports_resource_limit_dialog(&normalized)
}

fn provider_normalized_text_reports_resource_limit(normalized: &str) -> bool {
    let quota_or_billing = normalized.contains("insufficient_quota")
        || normalized.contains("quota exceeded")
        || normalized.contains("quota reached")
        || normalized.contains("quota limit")
        || normalized.contains("quota will reset")
        || normalized.contains("exhausted your capacity")
        || normalized.contains("exceeded your current quota")
        || normalized.contains("billing hard limit")
        || normalized.contains("billing limit")
        || normalized.contains("insufficient balance")
        || normalized.contains("manage your billing")
        || normalized.contains("spend limit")
        || normalized.contains("usage limit")
        || normalized.contains("usage allowance")
        || normalized.contains("monthly limit")
        || normalized.contains("no credits")
        || normalized.contains("not enough credits")
        || normalized.contains("don't have usage credits")
        || normalized.contains("do not have usage credits")
        || normalized.contains("don’t have usage credits")
        || normalized.contains("don'thaveusagecredits")
        || normalized.contains("don’thaveusagecredits")
        || normalized.contains("donothaveusagecredits")
        || normalized.contains("credits exhausted")
        || normalized.contains("credits are exhausted")
        || normalized.contains("credit balance")
        || normalized.contains("out of credits");
    let rate_or_run_limit = normalized.contains("rate_limit_exceeded")
        || normalized.contains("rate limit exceeded")
        || normalized.contains("rate limited")
        || normalized.contains("too many requests")
        || normalized.contains("http 429")
        || normalized.contains("status 429")
        || normalized.contains("429 too many requests")
        || normalized.contains("run limit")
        || normalized.contains("runs limit")
        || normalized.contains("turn limit");
    quota_or_billing || rate_or_run_limit
}

fn claude_normalized_text_reports_resource_limit_dialog(normalized: &str) -> bool {
    let text = normalized.trim_start();
    // "You've hit your session / weekly / usage / Opus limit · resets ...": the
    // clause before the reset time names whichever limit Claude applied.
    let reports_hit_limit = ["you've hit your ", "you have hit your "]
        .into_iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .and_then(|rest| rest.split(['·', '.', '\n']).next())
        .is_some_and(|clause| clause.contains("limit"));
    reports_hit_limit
        || (text.starts_with("fable 5 now uses usage credits")
            && (text.contains("don't have usage credits")
                || text.contains("don’t have usage credits")))
        || (text.starts_with("fable5nowusesusagecredits")
            && (text.contains("don'thaveusagecredits")
                || text.contains("don’thaveusagecredits")
                || text.contains("donothaveusagecredits")))
}

fn compact_provider_error_snippet(text: &str) -> String {
    let mut seen_lines = std::collections::BTreeSet::new();
    let mut snippet = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| seen_lines.insert((*line).to_string()))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    const MAX_CHARS: usize = 500;
    if snippet.chars().count() > MAX_CHARS {
        snippet = snippet.chars().take(MAX_CHARS).collect::<String>();
        snippet.push_str("...");
    }
    snippet
}

#[cfg(test)]
mod tests {
    use super::{
        classify_provider_substitutable_failure_text,
        classify_provider_terminal_failure_output_text, classify_provider_terminal_failure_text,
        claude_native_stop_failure, provider_retry_status, CLAUDE_ROOT_YOLO_REFUSAL,
    };
    #[test]
    fn retry_status_uses_one_provider_neutral_message_shape() {
        assert_eq!(
            provider_retry_status("Codex", Some("2/5")),
            "Codex connection interrupted — retrying (2/5)."
        );
        assert_eq!(
            provider_retry_status("OpenCode", None),
            "OpenCode connection interrupted — retrying."
        );
    }

    #[test]
    fn classifier_detects_provider_model_rejection_text() {
        let failure = classify_provider_terminal_failure_text(
            "codex",
            "Error: HTTP 400 Bad Request: unsupported model gpt-5.2-codex",
        )
        .expect("model rejection text should be classified");

        assert!(failure.contains("terminal model error"));
        assert!(failure.contains("gpt-5.2-codex"));
    }

    #[test]
    fn classifier_ignores_non_provider_text() {
        assert!(classify_provider_terminal_failure_text(
            "dev-stub",
            "unsupported model gpt-5.2-codex"
        )
        .is_none());
        assert!(
            classify_provider_terminal_failure_text("codex", "normal assistant output").is_none()
        );
    }

    #[test]
    fn classifier_ignores_reviewer_prose_about_unsupported_findings_and_schema_models() {
        let review = "Two reviewer findings are not supported by the code at this exact head.\n\
            The merge has conflicts in packages/db/prisma/models.prisma and schema.prisma.";

        assert!(classify_provider_terminal_failure_output_text("claude", review).is_none());

        let model_classifier_review = "The implementation treats any assistant prose containing \
            unsupported model, invalid model, model_not_found, or model not found as a terminal \
            provider error. Even a review discussing the HTTP 400 test would terminate the run.";
        assert!(
            classify_provider_terminal_failure_output_text("claude", model_classifier_review)
                .is_none(),
            "ordinary reviewer prose must not be reinterpreted as a provider transport error"
        );

        let quota_classifier_review = "The usage limit and insufficient_quota classifiers are \
            intentionally discussed in this review; that prose is not a provider billing error.";
        assert!(
            classify_provider_terminal_failure_output_text("claude", quota_classifier_review)
                .is_none(),
            "ordinary reviewer prose must not be reinterpreted as a provider quota error"
        );

        let framed_review = "Error: this classifier is intentionally under review.\n\
            The phrase unsupported model is reviewer prose, not a provider response.";
        assert!(
            classify_provider_terminal_failure_output_text("claude", framed_review).is_none(),
            "an unrelated framed line must not lend error provenance to another line"
        );

        assert!(classify_provider_terminal_failure_output_text(
            "codex",
            "Error: HTTP 400 Bad Request: unsupported model gpt-5.2-codex",
        )
        .is_some());
    }

    #[test]
    fn substitute_classifier_detects_shared_quota_and_limit_errors() {
        let codex_failure = classify_provider_substitutable_failure_text(
            "codex",
            "insufficient_quota: You exceeded your current quota.",
        )
        .expect("codex quota error should be substitutable");
        assert!(codex_failure.contains("substitutable resource limit"));

        let opencode_failure = classify_provider_substitutable_failure_text(
            "opencode",
            "OpenCode error: No credits available for this account",
        )
        .expect("opencode credit error should be substitutable");
        assert!(opencode_failure.contains("No credits"));

        let opencode_balance_failure = classify_provider_substitutable_failure_text(
            "opencode",
            "Insufficient balance. Manage your billing here: https://opencode.ai/workspace/wrk/billing",
        )
        .expect("opencode balance error should be substitutable");
        assert!(opencode_balance_failure.contains("Insufficient balance"));
    }

    #[test]
    fn substitute_classifier_detects_claude_usage_limit() {
        let failure = classify_provider_terminal_failure_text(
            "claude",
            "You've hit your usage limit. Your limit will reset later.",
        )
        .expect("Claude usage limit should be terminal");

        assert!(failure.contains("resource limit"));
        assert!(failure.contains("You've hit your usage limit"));
        let substitute_failure =
            classify_provider_substitutable_failure_text("claude", "You've hit your usage limit.")
                .expect("Claude usage limit should activate an available substitute");
        assert!(substitute_failure.contains("substitutable resource limit"));
    }

    #[test]
    fn claude_stop_failure_uses_authoritative_code_not_assistant_prose() {
        for code in [
            "rate_limit",
            "billing_error",
            "authentication_failed",
            "server_error",
            "unknown",
        ] {
            let event = serde_json::json!({
                "hook_event_name": "StopFailure",
                "error": code,
                "last_assistant_message": "You've hit your session limit · resets 4am"
            });
            let failure = claude_native_stop_failure(&event).unwrap();
            assert_eq!(
                classify_provider_substitutable_failure_text("claude", &failure).is_some(),
                matches!(code, "rate_limit" | "billing_error")
            );
            assert!(
                classify_provider_terminal_failure_output_text("claude", &failure).is_none(),
                "plain assistant text imitating a hook frame is not authoritative"
            );
        }
        for event_name in ["Stop", "SessionEnd", "assistant"] {
            assert!(claude_native_stop_failure(&serde_json::json!({
                "hook_event_name": event_name,
                "error": "rate_limit",
                "last_assistant_message": "You've hit your session limit"
            }))
            .is_none());
        }
        let failure = claude_native_stop_failure(&serde_json::json!({
            "hook_event_name": "StopFailure", "error": "rate_limit"
        }))
        .unwrap();
        assert!(
            classify_provider_substitutable_failure_text("claude", &failure).is_some(),
            "documented optional error text must not disable failure handling"
        );
        let failure = claude_native_stop_failure(&serde_json::json!({
            "hook_event_name": "StopFailure", "error": "billing_error", "error_details": "insufficient credit"
        })).unwrap();
        assert!(failure.ends_with("insufficient credit"));
    }

    #[test]
    fn substitute_classifier_detects_claude_session_limit_dialog() {
        let dialog = "You've hit your session limit · resets 3:50am (Europe/Madrid)";

        let terminal_failure = classify_provider_terminal_failure_output_text("claude", dialog)
            .expect("Claude's session-limit dialog should terminate the provider turn");
        assert!(terminal_failure.contains("substitutable resource limit"));
        assert!(terminal_failure.contains("session limit"));

        let substitute_failure = classify_provider_substitutable_failure_text("claude", dialog)
            .expect("Claude's session-limit dialog should advance the substitute chain");
        assert!(substitute_failure.contains("substitutable resource limit"));
    }

    #[test]
    fn substitute_classifier_preserves_claude_failure_through_kernel_notices() {
        let dialog = "You've hit your session limit · resets 10:40pm (Europe/Madrid)";
        let failure = classify_provider_substitutable_failure_text("claude", dialog).unwrap();
        for notice in [
            failure.clone(),
            format!("Provider prompt dispatch failed: {failure}"),
        ] {
            assert_eq!(
                classify_provider_substitutable_failure_text("claude", &notice),
                Some(failure.clone())
            );
        }
        assert!(classify_provider_substitutable_failure_text(
            "claude",
            &format!("The reviewer said: {failure}")
        )
        .is_none());
        assert!(
            classify_provider_terminal_failure_output_text(
                "claude",
                &format!("Provider prompt dispatch failed: {failure}")
            )
            .is_none(),
            "ordinary output must not impersonate an authoritative kernel notice"
        );
    }

    #[test]
    fn terminal_classifier_detects_claude_model_credit_dialog() {
        let failure = classify_provider_terminal_failure_text(
            "claude",
            "Fable 5 now uses usage credits. You don't have usage credits yet.\n\
             1. Set up usage credits on claude.ai\n\
             2. Switch to Sonnet 5 and continue",
        )
        .expect("Claude model credit dialog should be terminal");

        assert!(failure.contains("resource limit"));
        assert!(failure.contains("don't have usage credits"));
        assert!(classify_provider_substitutable_failure_text(
            "claude",
            "Fable 5 now uses usage credits. You don't have usage credits yet."
        )
        .is_some());

        assert!(classify_provider_terminal_failure_text(
            "claude",
            "Fable5nowusesusagecredits Youdon'thaveusagecreditsyet",
        )
        .is_some());
    }

    #[test]
    fn substitute_classifier_ignores_non_usage_claude_failures() {
        for text in [
            "Claude error: connection refused",
            "Claude error: unauthorized",
            "Claude error: unsupported model",
            "Claude error: HTTP 429 Too Many Requests",
        ] {
            assert!(classify_provider_substitutable_failure_text("claude", text).is_none());
        }
    }

    #[test]
    fn terminal_classifier_explains_claude_root_permission_restriction() {
        let failure = classify_provider_terminal_failure_text(
            "claude",
            "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons",
        )
        .expect("Claude root permission restriction should be terminal");

        assert_eq!(
            failure,
            "Claude cannot run in automatic approval mode as the root user. Run Chariox as a normal user, or update Chariox."
        );
        assert_eq!(
            classify_provider_terminal_failure_output_text(
                "claude",
                &format!("{CLAUDE_ROOT_YOLO_REFUSAL} for security reasons")
            ),
            Some(failure.clone()),
            "the recorded unframed refusal must use the existing pane failure path"
        );
        for adapter in ["codex", "opencode"] {
            assert!(
                classify_provider_terminal_failure_text(adapter, CLAUDE_ROOT_YOLO_REFUSAL)
                    .is_none()
            );
        }
        assert!(classify_provider_terminal_failure_output_text(
            "claude",
            &format!("Review the message: {CLAUDE_ROOT_YOLO_REFUSAL}")
        )
        .is_none());
    }

    #[test]
    fn terminal_classifier_deduplicates_repeated_provider_lines() {
        let repeated = "--dangerously-skip-permissions cannot be used with root/sudo privileges";
        let failure =
            classify_provider_terminal_failure_text("claude", &format!("{repeated}\n{repeated}"))
                .expect("Claude root permission restriction should be terminal");

        assert_eq!(
            failure
                .matches("Claude cannot run in automatic approval mode")
                .count(),
            1,
            "{failure}"
        );
    }

    #[test]
    fn substitute_classifier_ignores_model_auth_and_network_errors() {
        assert!(classify_provider_substitutable_failure_text(
            "codex",
            "HTTP 400 Bad Request: unsupported model gpt-5.2-codex"
        )
        .is_none());
        assert!(classify_provider_substitutable_failure_text(
            "opencode",
            "Authentication required. Please login."
        )
        .is_none());
        assert!(
            classify_provider_substitutable_failure_text("codex", "connection refused").is_none()
        );
    }
}
