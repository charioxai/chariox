// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::history::SessionHistoryExternalObservation;
use crate::provider::ProviderRunTokenUsage;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedExternalProviderTurn {
    pub role: ObservedExternalProviderTurnRole,
    pub text: String,
    pub provider_turn_id: Option<String>,
    pub observed_at_ms: Option<u64>,
    pub user_origin: crate::provider::ClaudeUserTurnOrigin,
}

impl ObservedExternalProviderTurn {
    pub fn with_user_origin(mut self, user_origin: crate::provider::ClaudeUserTurnOrigin) -> Self {
        self.user_origin = user_origin;
        self
    }
    pub fn stable_fallback_id(&self) -> String {
        format!(
            "observed-v1-{}-{:016x}",
            role_text(self.role),
            stable_observed_turn_hash(self.role, &self.text, self.observed_at_ms)
        )
    }

    pub fn provider_turn_id_or_fallback(&self) -> String {
        self.provider_turn_id
            .clone()
            .unwrap_or_else(|| self.stable_fallback_id())
    }

    pub fn external_merge_key(&self, provider: &str, provider_session_id: &str) -> String {
        crate::history::external_provider_observed_merge_key(
            provider,
            provider_session_id,
            &self.provider_turn_id_or_fallback(),
        )
    }
}

fn stable_observed_turn_hash(
    role: ObservedExternalProviderTurnRole,
    text: &str,
    observed_at_ms: Option<u64>,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    stable_observed_turn_hash_bytes(&mut hash, role_text(role).as_bytes());
    stable_observed_turn_hash_bytes(&mut hash, &[0]);
    stable_observed_turn_hash_bytes(&mut hash, text.as_bytes());
    stable_observed_turn_hash_bytes(&mut hash, &[0]);
    match observed_at_ms {
        Some(value) => {
            stable_observed_turn_hash_bytes(&mut hash, &[1]);
            stable_observed_turn_hash_bytes(&mut hash, &value.to_be_bytes());
        }
        None => stable_observed_turn_hash_bytes(&mut hash, &[0]),
    }
    hash
}

fn stable_observed_turn_hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum ObservedExternalProviderTurnRole {
    User,
    Assistant,
    Reasoning,
    Tool,
    Status,
    Compaction,
    ContextCompacted,
}

impl ObservedExternalProviderTurnRole {
    pub fn session_history_kind(self) -> crate::history::SessionHistoryEntryKind {
        match self {
            Self::User => crate::history::SessionHistoryEntryKind::UserPrompt,
            Self::Assistant => crate::history::SessionHistoryEntryKind::ProviderOutput,
            Self::Reasoning => crate::history::SessionHistoryEntryKind::ProviderReasoning,
            Self::Tool => crate::history::SessionHistoryEntryKind::ProviderTool,
            Self::Status | Self::Compaction => {
                crate::history::SessionHistoryEntryKind::ProviderStatus
            }
            Self::ContextCompacted => crate::history::SessionHistoryEntryKind::ContextCompacted,
        }
    }
}

pub fn observed_role(role: Option<&str>) -> Option<ObservedExternalProviderTurnRole> {
    match role {
        Some("user") => Some(ObservedExternalProviderTurnRole::User),
        Some("assistant") => Some(ObservedExternalProviderTurnRole::Assistant),
        Some("reasoning") => Some(ObservedExternalProviderTurnRole::Reasoning),
        Some("tool") => Some(ObservedExternalProviderTurnRole::Tool),
        Some("status") => Some(ObservedExternalProviderTurnRole::Status),
        Some("context_compacted") => Some(ObservedExternalProviderTurnRole::ContextCompacted),
        _ => None,
    }
}

pub fn clean_observed_turn_text(role: Option<&str>, text: String) -> Option<String> {
    match observed_role(role)? {
        ObservedExternalProviderTurnRole::User => clean_provider_prompt(text),
        ObservedExternalProviderTurnRole::Assistant => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        ObservedExternalProviderTurnRole::Reasoning
        | ObservedExternalProviderTurnRole::Tool
        | ObservedExternalProviderTurnRole::Status
        | ObservedExternalProviderTurnRole::Compaction => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        ObservedExternalProviderTurnRole::ContextCompacted => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
    }
}

pub fn text_from_content(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let parts = items
                .iter()
                .filter_map(|item| {
                    item.get("text")
                        .or_else(|| item.get("content"))
                        .or_else(|| item.get("value"))
                        .and_then(Value::as_str)
                })
                .collect::<Vec<_>>();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(_) => value
            .get("text")
            .or_else(|| value.get("content"))
            .or_else(|| value.get("value"))
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

pub fn clean_provider_prompt(prompt: String) -> Option<String> {
    // Decode before provider wrapper removal or whitespace compaction destroys
    // the frame's byte offsets. Leading <system_context> blocks injected by
    // Antigravity sit before the frame and must be stripped first without
    // touching any quoted <system_context> inside the framed handoff body.
    let without_leading_system_context = strip_leading_observed_system_context_blocks(&prompt);
    let request = strip_observed_account_handoff(without_leading_system_context);
    if request != without_leading_system_context {
        return (!request.trim().is_empty()).then(|| request.trim().to_string());
    }
    let prompt = strip_observed_generated_prompt_context(prompt.trim()).trim();
    if prompt.is_empty()
        || prompt.starts_with("# AGENTS.md instructions")
        || prompt.starts_with("<environment_context>")
        || prompt.starts_with("<recommended_plugins>")
        || prompt.starts_with("<skills_instructions>")
        || prompt.starts_with("<apps_instructions>")
        || prompt.starts_with("<plugins_instructions>")
        || prompt.starts_with("Native provider execution is enabled")
    {
        return None;
    }
    let prompt = prompt
        .split("## My request for Codex:")
        .last()
        .unwrap_or(prompt)
        .split("## My request:")
        .last()
        .unwrap_or(prompt)
        .trim();
    (!prompt.is_empty()).then(|| compact_whitespace(prompt))
}

fn compact_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn role_text(role: ObservedExternalProviderTurnRole) -> &'static str {
    match role {
        ObservedExternalProviderTurnRole::User => "user",
        ObservedExternalProviderTurnRole::Assistant => "assistant",
        ObservedExternalProviderTurnRole::Reasoning => "reasoning",
        ObservedExternalProviderTurnRole::Tool => "tool",
        ObservedExternalProviderTurnRole::Status => "status",
        ObservedExternalProviderTurnRole::Compaction => "compaction",
        ObservedExternalProviderTurnRole::ContextCompacted => "context_compacted",
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ExternalProviderObservationPolicy<'a> {
    provider: &'a str,
}

#[derive(Debug, Clone, Copy)]
struct ExternalProviderObservationSpec {
    provider: &'static str,
    requires_explicit_completion: bool,
    settling_status_prefixes: &'static [&'static str],
    settling_status_fragments: &'static [&'static str],
    passive_status_prefixes: &'static [&'static str],
    projects_token_usage: bool,
    observed_user_turn_can_grow: bool,
}

const EXTERNAL_PROVIDER_OBSERVATION_SPECS: &[ExternalProviderObservationSpec] = &[
    ExternalProviderObservationSpec {
        provider: "codex",
        requires_explicit_completion: true,
        settling_status_prefixes: &["codex task_complete", "codex event turn_aborted"],
        settling_status_fragments: &["\"type\":\"turn_aborted\"", "\"type\": \"turn_aborted\""],
        passive_status_prefixes: &["codex token_count"],
        projects_token_usage: true,
        observed_user_turn_can_grow: false,
    },
    ExternalProviderObservationSpec {
        provider: "claude",
        requires_explicit_completion: false,
        settling_status_prefixes: &["claude message completed"],
        settling_status_fragments: &[],
        passive_status_prefixes: &[
            "claude last-prompt",
            "claude ai-title",
            "claude queue-operation",
        ],
        projects_token_usage: false,
        observed_user_turn_can_grow: false,
    },
    ExternalProviderObservationSpec {
        provider: "opencode",
        requires_explicit_completion: true,
        settling_status_prefixes: &["opencode message completed"],
        settling_status_fragments: &[],
        passive_status_prefixes: &[],
        projects_token_usage: false,
        observed_user_turn_can_grow: false,
    },
    ExternalProviderObservationSpec {
        provider: "antigravity",
        requires_explicit_completion: false,
        settling_status_prefixes: &["antigravity message completed"],
        settling_status_fragments: &[],
        passive_status_prefixes: &[],
        projects_token_usage: false,
        observed_user_turn_can_grow: true,
    },
];

impl<'a> ExternalProviderObservationPolicy<'a> {
    pub fn for_provider(provider: &'a str) -> Self {
        Self { provider }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn configured_provider_ids() -> impl Iterator<Item = &'static str> {
        EXTERNAL_PROVIDER_OBSERVATION_SPECS
            .iter()
            .map(|spec| spec.provider)
    }

    pub fn is_configured(self) -> bool {
        self.spec().is_some()
    }

    fn spec(self) -> Option<&'static ExternalProviderObservationSpec> {
        let provider = self.provider.trim();
        EXTERNAL_PROVIDER_OBSERVATION_SPECS
            .iter()
            .find(|spec| provider.eq_ignore_ascii_case(spec.provider))
    }

    pub fn uses_explicit_completion(self) -> bool {
        self.spec()
            .is_some_and(|spec| spec.requires_explicit_completion)
    }

    pub fn observed_user_turn_can_grow(self) -> bool {
        self.spec()
            .is_some_and(|spec| spec.observed_user_turn_can_grow)
    }

    /// Decides whether an observed user turn is provider-internal control,
    /// honouring explicit provider provenance before falling back to unmarked
    /// text heuristics for older provider versions.
    pub fn observed_user_turn_is_internal_control(
        self,
        turn: &ObservedExternalProviderTurn,
    ) -> bool {
        match turn.user_origin {
            crate::provider::ClaudeUserTurnOrigin::Person => false,
            crate::provider::ClaudeUserTurnOrigin::TaskNotification => true,
            crate::provider::ClaudeUserTurnOrigin::Unknown => {
                self.user_prompt_is_internal_control(&turn.text)
            }
        }
    }

    pub fn user_prompt_is_internal_control(self, text: &str) -> bool {
        if !self.provider.trim().eq_ignore_ascii_case("claude") {
            return false;
        }
        let text = text.trim();
        let continuation = text
            .strip_prefix("This session is being continued from a previous conversation that ran out of context.")
            .and_then(|body| body.trim_start().strip_prefix("The summary below covers the earlier portion of the conversation."))
            .is_some_and(|body| body.trim_start().starts_with("Summary:"));
        self.user_prompt_is_compaction_control(text)
            || self.user_prompt_is_interrupt_marker(text)
            || crate::provider::is_claude_task_notification_envelope(text)
            || continuation
    }

    /// Claude records a stop as a user turn: "[Request interrupted by user]", or "… for tool use"
    /// when the stop cancelled a tool call. Neither is the person's prompt.
    pub fn user_prompt_is_interrupt_marker(self, text: &str) -> bool {
        self.provider.trim().eq_ignore_ascii_case("claude")
            && matches!(
                text.trim(),
                "[Request interrupted by user]" | "[Request interrupted by user for tool use]"
            )
    }

    pub fn user_prompt_is_compaction_control(self, text: &str) -> bool {
        if !self.provider.trim().eq_ignore_ascii_case("claude") {
            return false;
        }
        let text = text.trim();
        let command = text
            .strip_prefix("<command-name>/compact</command-name>")
            .and_then(|body| {
                body.trim_start()
                    .strip_prefix("<command-message>compact</command-message>")
            })
            .and_then(|body| body.trim_start().strip_prefix("<command-args>"))
            .is_some_and(|body| body.ends_with("</command-args>"));
        let output = text
            .strip_prefix("<local-command-stdout>")
            .and_then(|body| body.strip_suffix("</local-command-stdout>"))
            .is_some_and(|body| body.trim() == "Compacted");
        command || output
    }

    pub fn status_settles(self, text: &str) -> bool {
        self.spec().is_some_and(|spec| {
            spec.settling_status_prefixes
                .iter()
                .any(|prefix| status_text_starts_with(text, prefix))
                || spec
                    .settling_status_fragments
                    .iter()
                    .any(|fragment| text.contains(fragment))
        })
    }

    pub fn status_is_passive_telemetry(self, text: &str) -> bool {
        self.spec().is_some_and(|spec| {
            spec.passive_status_prefixes
                .iter()
                .any(|prefix| status_text_starts_with(text, prefix))
        })
    }

    pub fn status_usage(self, text: &str) -> Option<ProviderRunTokenUsage> {
        if !self.spec().is_some_and(|spec| spec.projects_token_usage) {
            return None;
        }
        let (header, payload) = text.split_once('\n')?;
        if !header.trim().eq_ignore_ascii_case("codex token_count") {
            return None;
        }
        let payload: serde_json::Value = serde_json::from_str(payload).ok()?;
        let context_tokens = first_u64_path(
            &payload,
            &[
                &["info", "total_token_usage", "total_tokens"],
                &["total_token_usage", "total_tokens"],
                &["info", "totalTokenUsage", "totalTokens"],
                &["totalTokenUsage", "totalTokens"],
                &["last", "total_tokens"],
                &["last", "totalTokens"],
            ],
        );
        let context_window = first_u64_path(
            &payload,
            &[
                &["info", "model_context_window"],
                &["info", "modelContextWindow"],
                &["model_context_window"],
                &["modelContextWindow"],
            ],
        );
        let context_tokens_with_window = match (context_tokens, context_window) {
            (Some(tokens), Some(window)) if tokens <= window => Some(tokens),
            _ => None,
        };
        (context_tokens.is_some() || context_window.is_some()).then_some(ProviderRunTokenUsage {
            accounting: None,
            turn_accounting: None,
            total_tokens: context_tokens,
            last_tokens: context_tokens,
            context_tokens: context_tokens_with_window,
            context_window,
        })
    }

    pub fn turn_is_passive_telemetry(self, turn: &ObservedExternalProviderTurn) -> bool {
        turn.role == ObservedExternalProviderTurnRole::Compaction
            || (turn.role == ObservedExternalProviderTurnRole::Status
                && self.status_is_passive_telemetry(&turn.text))
    }

    pub fn latest_effective_turn_settles(self, turns: &[ObservedExternalProviderTurn]) -> bool {
        let Some(latest) = turns
            .iter()
            .rev()
            .find(|turn| !self.turn_is_passive_telemetry(turn))
            .or_else(|| turns.last())
        else {
            return false;
        };
        match latest.role {
            ObservedExternalProviderTurnRole::Status => self.status_settles(&latest.text),
            ObservedExternalProviderTurnRole::Assistant
            | ObservedExternalProviderTurnRole::User
            | ObservedExternalProviderTurnRole::Reasoning
            | ObservedExternalProviderTurnRole::Tool
            | ObservedExternalProviderTurnRole::Compaction
            | ObservedExternalProviderTurnRole::ContextCompacted => false,
        }
    }

    /// The answer that ended the last of `turns` (oldest first), when the provider finished that
    /// turn itself at or after `since_ms`. A turn that was stopped, failed, was cut off or still
    /// works has none.
    pub fn final_answer_since(
        self,
        turns: &[ObservedExternalProviderTurn],
        since_ms: u64,
    ) -> Option<&str> {
        let mut latest_first = turns
            .iter()
            .rev()
            .filter(|turn| !self.turn_is_passive_telemetry(turn));
        let end = latest_first.next()?;
        if end.role != ObservedExternalProviderTurnRole::Status || !self.status_finishes(&end.text)
        {
            return None;
        }
        // Codex reports the finished item between its answer and the turn's end.
        let answer = latest_first.find(|turn| {
            turn.role != ObservedExternalProviderTurnRole::Status
                || status_reports_a_failure(&turn.text)
        })?;
        (answer.role == ObservedExternalProviderTurnRole::Assistant
            && [end, answer]
                .iter()
                .all(|turn| turn.observed_at_ms.is_some_and(|at| at >= since_ms)))
        .then_some(answer.text.as_str())
    }

    /// A settling status of a turn the provider brought to its own end.
    fn status_finishes(self, text: &str) -> bool {
        self.status_settles(text)
            && !text.contains("turn_aborted")
            && !status_reports_a_failure(text)
            && !status_details_carry_an_error(text)
            && !["max_tokens", "refusal", "pause_turn", "length"]
                .iter()
                .any(|reason| text.contains(&format!("\"{reason}\"")))
    }

    pub fn observation_for_turn(
        self,
        turn: &ObservedExternalProviderTurn,
    ) -> Option<SessionHistoryExternalObservation> {
        SessionHistoryExternalObservation {
            settles_active_prompt: turn.role == ObservedExternalProviderTurnRole::Status
                && self.status_settles(&turn.text),
            passive_telemetry: self.turn_is_passive_telemetry(turn),
        }
        .useful()
    }
}

/// Whether the first line of a status, which names it, tells of an error or a stop.
fn status_reports_a_failure(text: &str) -> bool {
    let name = text.lines().next().unwrap_or_default();
    ["error", "failed", "aborted"]
        .iter()
        .any(|word| name.contains(word))
}

/// Whether the details of a status, one field per line below its name, have an error of their own.
fn status_details_carry_an_error(text: &str) -> bool {
    text.lines().skip(1).any(|line| {
        line.strip_prefix("  \"error\": ")
            .is_some_and(|error| error.trim_end_matches(',') != "null")
    })
}

fn status_text_starts_with(text: &str, prefix: &str) -> bool {
    let text = text.trim_start();
    let Some(header) = text.get(..prefix.len()) else {
        return false;
    };
    if !header.eq_ignore_ascii_case(prefix) {
        return false;
    }
    text[prefix.len()..]
        .chars()
        .next()
        .is_none_or(char::is_whitespace)
}

fn first_u64_path(value: &serde_json::Value, paths: &[&[&str]]) -> Option<u64> {
    paths.iter().find_map(|path| read_u64_path(value, path))
}

fn read_u64_path(value: &serde_json::Value, path: &[&str]) -> Option<u64> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_u64()
}

/// Decode one complete official Claude collapsed-paste envelope. Both hook
/// acknowledgement and observed-history ownership use this exact wrapper rule.
pub fn claude_native_pasted_prompt_body(text: &str) -> Option<&str> {
    let tag = text.trim().strip_prefix("<pasted_content id=\"")?;
    let (id, body) = tag.split_once("\">")?;
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    let closing = format!("</pasted_content id=\"{id}\">");
    body.strip_suffix(&closing).map(str::trim)
}

pub fn normalized_observed_prompt_text(text: &str) -> Option<String> {
    normalized_observed_prompt_text_after_mentions(text, &[])
}

/// `normalized_observed_prompt_text` for the echo of a Chariox prompt: Claude's native prompt starts with
/// the `@path` mention of each file the kernel attached (`claude_attachment_mention`), so those leading
/// mentions, and only those paths, are not part of what the person typed.
pub fn normalized_observed_prompt_text_after_mentions(
    text: &str,
    attachment_paths: &[String],
) -> Option<String> {
    let text = claude_native_pasted_prompt_body(text).unwrap_or(text);
    // Decode any byte-counted account-handoff frame before stripping all `<system_context>`
    // blocks, so nested `<system_context>` tags inside the handoff history never shift `context_bytes`.
    let without_account_handoff = strip_observed_account_handoff(text);
    let without_system_context = strip_observed_system_context_blocks(without_account_handoff);
    let without_provider_attachment_suffix =
        strip_observed_provider_attachment_suffix(&without_system_context);
    let without_attachments = strip_observed_attachment_markup(without_provider_attachment_suffix);
    let without_mentions =
        strip_leading_native_attachment_mentions(&without_attachments, attachment_paths);
    let normalized = strip_observed_generated_prompt_context(without_mentions)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!normalized.is_empty()).then_some(normalized)
}

/// Splits observed prompt text around Chariox-injected `<system_context>...</system_context>`
/// blocks (used by Antigravity prompts and steers, and concatenated across turns in
/// `conversations_fts`), returning the non-empty user segments outside those blocks.
pub fn observed_prompt_segments_without_system_context(text: &str) -> Vec<&str> {
    const OPEN: &str = "<system_context>";
    const CLOSE: &str = "</system_context>";
    let mut segments = Vec::new();
    let mut remaining = text;
    while let Some(start) = remaining.find(OPEN) {
        let before = remaining[..start].trim();
        if !before.is_empty() {
            segments.push(before);
        }
        let after_open = &remaining[start + OPEN.len()..];
        let Some(end) = after_open.find(CLOSE) else {
            let tail = remaining[start..].trim();
            if !tail.is_empty() {
                segments.push(tail);
            }
            return segments;
        };
        remaining = &after_open[end + CLOSE.len()..];
    }
    let tail = remaining.trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    segments
}

fn strip_observed_system_context_blocks(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("<system_context>") {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(observed_prompt_segments_without_system_context(text).join("\n"))
}

fn strip_leading_native_attachment_mentions<'a>(
    text: &'a str,
    attachment_paths: &[String],
) -> &'a str {
    let mut rest = text.trim_start();
    loop {
        let Some(mention) = rest.strip_prefix('@') else {
            return rest;
        };
        let (path, end) = if let Some(quoted) = mention.strip_prefix("\"/") {
            let mut escaped = false;
            let Some(close) = quoted.char_indices().find_map(|(index, ch)| {
                let closing = ch == '"' && !escaped;
                escaped = ch == '\\' && !escaped;
                closing.then_some(index)
            }) else {
                return rest;
            };
            let mut path = String::from("/");
            let mut chars = quoted[..close].chars();
            while let Some(ch) = chars.next() {
                path.push(if ch == '\\' {
                    chars.next().unwrap_or(ch)
                } else {
                    ch
                });
            }
            (path, 3 + close + 1)
        } else if mention.starts_with('/') {
            let length = mention.find(char::is_whitespace).unwrap_or(mention.len());
            (mention[..length].to_string(), 1 + length)
        } else {
            return rest;
        };
        if !attachment_paths.contains(&path) {
            return rest;
        }
        let after = &rest[end..];
        if !after.is_empty() && !after.starts_with(char::is_whitespace) {
            return rest;
        }
        rest = after.trim_start();
    }
}

fn strip_leading_observed_system_context_blocks(text: &str) -> &str {
    const OPEN: &str = "<system_context>";
    const CLOSE: &str = "</system_context>";
    let mut remaining = text.trim_start();
    while let Some(after_open) = remaining.strip_prefix(OPEN) {
        let Some(end) = after_open.find(CLOSE) else {
            break;
        };
        remaining = after_open[end + CLOSE.len()..].trim_start();
    }
    remaining
}

fn strip_observed_account_handoff(text: &str) -> &str {
    let trimmed = strip_leading_observed_system_context_blocks(text.trim());
    if let Some((request, suffix)) = super::account_handoff::decode_account_handoff(trimmed) {
        return if strip_observed_provider_attachment_suffix(suffix)
            .trim()
            .is_empty()
        {
            request
        } else {
            text
        };
    }
    let Some(context) = trimmed.strip_prefix("<chariox_context_handoff>") else {
        return text;
    };
    let Some((_, remainder)) = context.split_once("</chariox_context_handoff>") else {
        return text;
    };
    let Some(transition) = remainder
        .trim_start()
        .strip_prefix("Provider/account switch:")
    else {
        return text;
    };
    let Some((_, request)) = transition.split_once("<user_request>") else {
        return text;
    };
    // Historical, unframed records can only be decoded when unambiguous.
    // New provider prompts use byte-counted framing above.
    let Some((request, suffix)) = request.split_once("</user_request>") else {
        return text;
    };
    if !suffix.contains("</user_request>")
        && strip_observed_provider_attachment_suffix(suffix)
            .trim()
            .is_empty()
    {
        return request;
    }
    text
}

fn strip_observed_provider_attachment_suffix(text: &str) -> &str {
    for (start, _) in text.match_indices("Attachment:") {
        let header = text[start..].lines().next().unwrap_or_default();
        let Some(description) = header.strip_prefix("Attachment: ") else {
            continue;
        };
        let Some((label_and_mime, url)) = description.rsplit_once(") at ") else {
            continue;
        };
        let Some((label, mime)) = label_and_mime.rsplit_once(" (") else {
            continue;
        };
        if label.trim().is_empty() || mime.trim().is_empty() || url.trim().is_empty() {
            continue;
        }
        return text[..start].trim_end();
    }
    text
}

fn strip_observed_generated_prompt_context(text: &str) -> &str {
    text.find("<runtime-instructions>")
        .map(|index| &text[..index])
        .unwrap_or(text)
}

fn strip_observed_attachment_markup(text: &str) -> String {
    ["image", "file"]
        .into_iter()
        .fold(text.to_string(), |current, tag| {
            strip_observed_attachment_tag_blocks(&current, tag)
        })
}

fn strip_observed_attachment_tag_blocks(text: &str, tag: &str) -> String {
    let open_prefix = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut output = String::new();
    let mut remaining = text;
    while let Some(start) = remaining.find(&open_prefix) {
        output.push_str(&remaining[..start]);
        let after_open = &remaining[start..];
        let Some(end) = after_open.find(&close) else {
            output.push_str(after_open);
            return output;
        };
        remaining = &after_open[end + close.len()..];
    }
    output.push_str(remaining);
    output
}

#[cfg(test)]
mod tests;
