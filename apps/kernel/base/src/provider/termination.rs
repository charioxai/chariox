use serde::{Deserialize, Serialize};

use super::turn_outcome::{TurnOutcome, TurnOutcomeKind};

const MAX_PROVIDER_TERMINATION_REASON_CHARS: usize = 256;
const MAX_PROVIDER_TERMINATION_SIGNAL_CHARS: usize = 64;
const REDACTED_DIAGNOSTIC_VALUE: &str = "[redacted]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderRunTerminationCategory {
    ProcessExit,
    MemoryLimit,
    OutsideEnd,
    Signal,
    ExplicitProviderError,
    RuntimeFailure,
    TransportFailure,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRunTermination {
    pub category: ProviderRunTerminationCategory,
    pub reason: String,
    pub timestamp_ms: u64,
    /// Why the turn failed, typed once from the harness's own error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TurnOutcome>,
}

impl ProviderRunTermination {
    /// A person stopped the provider's process tree from Health: the turn ends
    /// cancelled, not as a provider error.
    pub fn outside_end(timestamp_ms: u64) -> Self {
        Self {
            category: ProviderRunTerminationCategory::OutsideEnd,
            reason: "Stopped from Machines.".into(),
            timestamp_ms,
            failure: Some(TurnOutcome::cancelled()),
        }
    }

    pub fn memory_limit(limit_bytes: u64, timestamp_ms: u64) -> Self {
        Self::ended_by_kernel(
            ProviderRunTerminationCategory::MemoryLimit,
            format!("provider process tree exceeded its memory limit of {limit_bytes} bytes"),
            timestamp_ms,
        )
    }

    /// Row 838: preserve the real memory-stop explanation (shared kernel machine
    /// memory budget + other consumers, or owner-set cap) instead of naming the
    /// whole machine budget as the provider's own limit.
    pub fn memory_limit_with_notice(
        limit_bytes: u64,
        notice: Option<String>,
        timestamp_ms: u64,
    ) -> Self {
        let detail = notice
            .as_deref()
            .map(str::trim)
            .map(|text| text.strip_prefix("chariox: ").unwrap_or(text))
            .filter(|text| !text.is_empty());
        match detail {
            Some(reason) => Self::ended_by_kernel(
                ProviderRunTerminationCategory::MemoryLimit,
                reason.to_string(),
                timestamp_ms,
            ),
            None => Self::memory_limit(limit_bytes, timestamp_ms),
        }
    }

    /// The memory controller killed the provider at the limit of the kernel's
    /// agent work: the turn names it and what frees memory; sending the
    /// request again starts a fresh provider.
    pub fn out_of_memory(
        kill: crate::runtime::process_resources::OomKill,
        timestamp_ms: u64,
    ) -> Self {
        let limit = match kill.bytes {
            0 => String::new(),
            bytes => format!(
                ", when agent work on this machine reached its {:.1} GiB memory limit",
                bytes as f64 / (1u64 << 30) as f64
            ),
        };
        let detail = format!(
            "the memory controller ended {} process(es) of this agent, the provider among them{limit}; stop other memory-heavy work or have the agent use less memory at once (such as a lower -j)",
            kill.kills
        );
        Self {
            category: ProviderRunTerminationCategory::MemoryLimit,
            reason: format!("out of memory: {detail}"),
            timestamp_ms,
            failure: Some(TurnOutcome::new(
                TurnOutcomeKind::Other,
                true,
                &format!("Out of memory: {detail}"),
            )),
        }
    }

    pub fn process_exit(exit_code: u32, timestamp_ms: u64) -> Self {
        let mut termination = Self::crashed(
            ProviderRunTerminationCategory::ProcessExit,
            format!("provider process exited with status {exit_code}"),
            timestamp_ms,
        );
        termination.failure = Some(TurnOutcome::new(
            TurnOutcomeKind::ProviderCrashed,
            true,
            &format!("Provider CLI exited with status {exit_code}."),
        ));
        termination
    }

    pub fn with_process_failure(mut self, failure: Option<&TurnOutcome>) -> Self {
        if let Some(failure) = failure.filter(|failure| failure.is_error()) {
            let Some(exit) = self.failure.as_ref() else {
                return self;
            };
            let (kind, retryable) = if failure.kind == TurnOutcomeKind::Other {
                (exit.kind, exit.retryable)
            } else {
                (failure.kind, failure.retryable)
            };
            self.failure = Some(TurnOutcome {
                kind,
                retryable,
                reason: format!("{}. {}", exit.reason.trim_end_matches('.'), failure.reason),
                answered_in_turn: None,
            });
        }
        self
    }

    pub fn signal(signal_name: &str, timestamp_ms: u64) -> Self {
        let signal_name = sanitize_signal_name(signal_name).unwrap_or("unknown");
        let mut termination = Self::crashed(
            ProviderRunTerminationCategory::Signal,
            format!("provider process terminated by signal {signal_name}"),
            timestamp_ms,
        );
        // The signal stays in the termination record and the log; the person's outcome is calm.
        termination.failure = Some(TurnOutcome::provider_failure(
            TurnOutcomeKind::ProviderCrashed,
            true,
        ));
        termination
    }

    /// `reason` is the harness's own error; its words and the code its adapter
    /// framed give the typed cause.
    pub fn explicit_provider_error(adapter_key: &str, reason: &str, timestamp_ms: u64) -> Self {
        Self::bounded(
            ProviderRunTerminationCategory::ExplicitProviderError,
            reason,
            "provider reported an explicit error",
            timestamp_ms,
            TurnOutcome::classify(adapter_key, reason),
        )
    }

    pub fn unknown_process_exit(timestamp_ms: u64) -> Self {
        let mut termination = Self::crashed(
            ProviderRunTerminationCategory::Unknown,
            "provider process exited without an available status".to_string(),
            timestamp_ms,
        );
        termination.failure = Some(TurnOutcome::provider_failure(
            TurnOutcomeKind::ProviderCrashed,
            true,
        ));
        termination
    }

    pub fn runtime_failure(reason: &str, timestamp_ms: u64) -> Self {
        Self::bounded(
            ProviderRunTerminationCategory::RuntimeFailure,
            reason,
            "provider runtime failed",
            timestamp_ms,
            TurnOutcome::new(TurnOutcomeKind::Other, false, reason),
        )
    }

    /// The provider stopped answering requests and its run was retired.
    pub fn unresponsive_provider(provider: &str, reason: &str, timestamp_ms: u64) -> Self {
        Self::bounded(
            ProviderRunTerminationCategory::RuntimeFailure,
            reason,
            "provider process stopped responding",
            timestamp_ms,
            TurnOutcome::provider_unresponsive(provider),
        )
    }

    /// The provider process was gone when the kernel next looked and no exit was seen.
    pub fn exit_unobserved(timestamp_ms: u64) -> Self {
        Self::crashed(
            ProviderRunTerminationCategory::RuntimeFailure,
            "the provider process was no longer running and its exit was not observed".to_string(),
            timestamp_ms,
        )
    }

    /// The machine, slice or kernel hosting the provider is gone, and the
    /// provider run with it.
    pub fn host_lost(reason: &str, timestamp_ms: u64) -> Self {
        let reason = sanitize_provider_diagnostic(reason);
        Self::crashed(
            ProviderRunTerminationCategory::RuntimeFailure,
            reason,
            timestamp_ms,
        )
    }

    pub fn transport_failure(reason: &str, timestamp_ms: u64) -> Self {
        Self::bounded(
            ProviderRunTerminationCategory::TransportFailure,
            reason,
            "provider transport failed",
            timestamp_ms,
            TurnOutcome::new(TurnOutcomeKind::Network, true, reason),
        )
    }

    /// The kernel itself ended the tree over a resource limit: the turn fails
    /// with that exact reason, and sending it again unchanged would end the
    /// same way.
    fn ended_by_kernel(
        category: ProviderRunTerminationCategory,
        reason: String,
        timestamp_ms: u64,
    ) -> Self {
        let failure = TurnOutcome::new(TurnOutcomeKind::Other, false, &reason);
        Self {
            category,
            reason,
            timestamp_ms,
            failure: Some(failure),
        }
    }

    fn crashed(
        category: ProviderRunTerminationCategory,
        reason: String,
        timestamp_ms: u64,
    ) -> Self {
        let failure = TurnOutcome::new(TurnOutcomeKind::ProviderCrashed, true, &reason);
        Self {
            category,
            reason,
            timestamp_ms,
            failure: Some(failure),
        }
    }

    fn bounded(
        category: ProviderRunTerminationCategory,
        reason: &str,
        fallback: &str,
        timestamp_ms: u64,
        failure: TurnOutcome,
    ) -> Self {
        let sanitized = sanitize_provider_diagnostic(reason);
        let sanitized = sanitized
            .chars()
            .take(MAX_PROVIDER_TERMINATION_REASON_CHARS)
            .collect::<String>();
        let sanitized = if sanitized.is_empty() {
            fallback.to_string()
        } else {
            sanitized
        };
        Self {
            category,
            reason: sanitized,
            timestamp_ms,
            failure: Some(failure),
        }
    }
}

pub fn sanitize_provider_diagnostic(reason: &str) -> String {
    redact_diagnostic(
        reason,
        is_evidence_character,
        MAX_PROVIDER_TERMINATION_REASON_CHARS,
        false,
    )
}

/// Provider errors may contain credentials and terminal controls even when they come from JSON.
pub fn sanitize_provider_failure_message(message: &str) -> String {
    redact_diagnostic(
        message,
        |ch| {
            !ch.is_control()
                && !matches!(
                    ch,
                    '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        },
        512,
        true,
    )
}

pub fn provider_exit_before_delivery_message(
    termination: &ProviderRunTermination,
    diagnostic: Option<&str>,
) -> String {
    // An exit can be observed by the native writer and the output pump. Keep
    // the first definitive explanation rather than wrapping it again.
    if let Some(diagnostic) = diagnostic.filter(|value| {
        value.starts_with("Your message did not reach the agent:")
            || value.starts_with("Provider exited before the prompt was delivered:")
    }) {
        return diagnostic.to_string();
    }
    let detail = diagnostic
        .map(sanitize_provider_diagnostic)
        .filter(|value| !value.is_empty())
        .map(|value| format!(" {value}"))
        .unwrap_or_default();
    format!(
        "Your message did not reach the agent: {}. Send it again.{detail}",
        termination.reason.trim_end_matches('.')
    )
}

fn redact_diagnostic(
    reason: &str,
    keep: fn(char) -> bool,
    max_chars: usize,
    summary_only: bool,
) -> String {
    let push_diagnostic_token =
        |output: &mut String, token: &str| push_diagnostic_token(output, token, keep);
    // The shared secret shapes first, over the whole text: a PEM block spans
    // lines, so no single token below shows it.
    let reason = strip_terminal_sequences(reason);
    let reason = crate::secret::redact_cached_vault_values(&reason);
    let reason = crate::secret_redaction::redact_secrets_as(&reason, REDACTED_DIAGNOSTIC_VALUE);
    let reason = if summary_only {
        reason
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
    } else {
        &reason
    };
    let normalized = reason
        .chars()
        .map(|character| {
            if character.is_control() || character.is_whitespace() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>();
    let mut sanitized = String::new();
    let mut redact_until_assignment = false;
    let mut redact_next = false;

    for token in normalized.split_whitespace() {
        if redact_until_assignment {
            if let Some((key, _, _)) = assignment_parts(token) {
                if is_sensitive_key(key) {
                    continue;
                }
                redact_until_assignment = false;
            } else {
                continue;
            }
        }

        if redact_next {
            if is_bearer_scheme(token) {
                push_diagnostic_token(&mut sanitized, token);
                continue;
            }
            push_diagnostic_token(&mut sanitized, REDACTED_DIAGNOSTIC_VALUE);
            redact_next = false;
            continue;
        }

        if let Some((key, separator, value)) = assignment_parts(token) {
            if is_sensitive_key(key) {
                push_diagnostic_token(
                    &mut sanitized,
                    &format!(
                        "{}{}{}",
                        sanitize_key(key),
                        separator,
                        REDACTED_DIAGNOSTIC_VALUE
                    ),
                );
                if value.is_empty() || sensitive_value_can_contain_spaces(key) {
                    redact_until_assignment = true;
                }
                continue;
            }
        }

        if is_bearer_scheme(token) {
            push_diagnostic_token(&mut sanitized, token);
            redact_next = true;
            continue;
        }

        if token_contains_sensitive_assignment(token) {
            push_diagnostic_token(&mut sanitized, REDACTED_DIAGNOSTIC_VALUE);
            continue;
        }

        if contains_json_sensitive_field(token) || looks_like_secret_token(token) {
            push_diagnostic_token(&mut sanitized, REDACTED_DIAGNOSTIC_VALUE);
            continue;
        }
        push_diagnostic_token(&mut sanitized, token);
    }

    sanitized.chars().take(max_chars).collect()
}

pub fn strip_terminal_sequences(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        let sequence = match character {
            '\u{1b}' => chars.next(),
            '\u{9b}' => Some('['),
            '\u{9d}' => Some(']'),
            '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => Some('P'),
            _ => {
                output.push(character);
                continue;
            }
        };
        match sequence {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']' | 'P' | 'X' | '^' | '_') => {
                while let Some(next) = chars.next() {
                    if matches!(next, '\u{7}' | '\u{9c}') {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(' '..='/') => {
                for next in chars.by_ref() {
                    if ('0'..='~').contains(&next) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    output
}

pub fn provider_launch_failure_diagnostic(
    provider_run_id: &str,
    error: &dyn std::fmt::Display,
    pty_tail: Option<&str>,
) -> String {
    let mut detail = error.to_string();
    if let Some(pty_tail) = pty_tail.filter(|tail| !tail.trim().is_empty()) {
        detail.push_str("; managed PTY early-exit output: ");
        detail.push_str(pty_tail);
    }
    let detail = sanitize_provider_diagnostic(&detail);
    format!("Provider launch `{provider_run_id}` failed before it became ready: {detail}")
}

fn sanitize_signal_name(signal_name: &str) -> Option<&str> {
    let signal_name = signal_name.trim();
    if signal_name.is_empty()
        || signal_name.chars().count() > MAX_PROVIDER_TERMINATION_SIGNAL_CHARS
        || !signal_name.chars().all(|character| {
            character.is_ascii_alphanumeric()
                || matches!(character, ' ' | '-' | '_' | '(' | ')' | '/')
        })
    {
        return None;
    }
    Some(signal_name)
}

fn assignment_parts(token: &str) -> Option<(&str, char, &str)> {
    let (index, separator) = token.char_indices().find_map(|(index, character)| {
        matches!(character, '=' | ':').then_some((index, character))
    })?;
    let key = token[..index].trim_matches(|character: char| {
        matches!(character, '"' | '\'' | '{' | '[' | '(' | ',' | ';')
    });
    (!key.is_empty()).then_some((key, separator, &token[index + separator.len_utf8()..]))
}

fn sanitize_key(key: &str) -> String {
    key.chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .collect()
}

fn is_tool_schema_diagnostic_key(key: &str) -> bool {
    let key = key
        .trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .to_ascii_lowercase()
        .replace('-', "_");
    key.starts_with("tools.") || key.ends_with(".input_schema") || key == "input_schema"
}

fn is_sensitive_key(key: &str) -> bool {
    let key = key
        .trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .to_ascii_lowercase()
        .replace('-', "_");
    key.contains("authorization")
        || key.contains("api_key")
        || key.contains("apikey")
        || key == "token"
        || key.ends_with("_token")
        || key.contains("secret")
        || key.contains("password")
        || key.contains("cookie")
        || key.contains("credential")
        || key.contains("prompt")
        || key.contains("command")
        || key == "cmd"
        || key == "env"
        || key == "stdin"
        || key == "stdout"
        || key == "stderr"
        || (key.contains("tool") && !is_tool_schema_diagnostic_key(&key))
}

fn sensitive_value_can_contain_spaces(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.contains("authorization")
        || key.contains("prompt")
        || key.contains("command")
        || key == "cmd"
        || key == "env"
        || key == "stdin"
        || key == "stdout"
        || key == "stderr"
        || (key.contains("tool") && !is_tool_schema_diagnostic_key(&key))
}

fn is_bearer_scheme(token: &str) -> bool {
    matches!(
        token
            .trim_matches(|character: char| !character.is_ascii_alphabetic())
            .to_ascii_lowercase()
            .as_str(),
        "bearer" | "basic"
    )
}

fn token_contains_sensitive_assignment(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    [
        "authorization=",
        "authorization:",
        "api_key=",
        "apikey=",
        "access_token=",
        "refresh_token=",
        "token=",
        "password=",
        "secret=",
        "cookie=",
        "prompt=",
        "command=",
        "cmd=",
        "env=",
        "stdin=",
        "stdout=",
        "stderr=",
        "tool=",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn contains_json_sensitive_field(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    [
        "\"authorization\":",
        "\"api_key\":",
        "\"apikey\":",
        "\"access_token\":",
        "\"refresh_token\":",
        "\"token\":",
        "\"password\":",
        "\"secret\":",
        "\"cookie\":",
        "\"prompt\":",
        "\"command\":",
        "\"env\":",
        "\"stdin\":",
        "\"stdout\":",
        "\"stderr\":",
        "\"tool\":",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// Short vendor-prefixed and bare base64-JSON tokens, which App-authored
/// text keeps: a diagnostic drops more than `secret_redaction` does.
fn looks_like_secret_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    (lower.starts_with("sk-")
        || lower.starts_with("sk_")
        || lower.starts_with("ghp_")
        || lower.starts_with("xoxb-")
        || lower.starts_with("eyj"))
        && token.chars().count() >= 12
}

fn is_evidence_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '-' | '_' | '.' | '/' | ':' | ',' | ';' | '(' | ')' | '[' | ']' | '\'' | '`'
        )
}

fn push_diagnostic_token(output: &mut String, token: &str, keep: fn(char) -> bool) {
    let token = token
        .chars()
        .filter(|character| keep(*character))
        .collect::<String>();
    if token.is_empty() {
        return;
    }
    if !output.is_empty() {
        output.push(' ');
    }
    output.push_str(&token);
}

#[cfg(test)]
mod tests {
    #[test]
    fn row2950_pending_delivery_diagnostic_is_wrapped_only_once() {
        let exit = super::ProviderRunTermination::process_exit(1, 42);
        let text = super::provider_exit_before_delivery_message(&exit, Some("workspace trust"));
        assert_eq!(text, "Your message did not reach the agent: provider process exited with status 1. Send it again. workspace trust");
        let previous = "Provider exited before the prompt was delivered: status 1. Retry the prompt to start a new provider run.";
        for diagnostic in [text.as_str(), previous] {
            assert_eq!(
                super::provider_exit_before_delivery_message(&exit, Some(diagnostic)),
                diagnostic
            );
        }
    }

    #[test]
    fn diagnostics_strip_terminal_sequences_before_redaction() {
        let input = "\u{1b}[2mstartup\u{1b}[0m \u{1b}[31mERROR\u{1b}[0m \u{1b}]8;;https://example.com\u{1b}\\detail\u{1b}]8;;\u{7} api_\u{1b}[32mkey=secret";
        assert_eq!(
            sanitize_provider_diagnostic(input),
            "startup ERROR detail api_key[redacted]"
        );
    }
    use super::*;

    #[test]
    fn evidence_redaction_drops_credentials() {
        for secret_bearing in [
            "upstream failed Authorization: Bearer sk-live-0123456789abcdef",
            "request failed api_key=sk-live-0123456789abcdef retry",
            r#"body {"token":"sk-live-0123456789abcdef"}"#,
            "login failed password=hunter2-0123456789abcdef",
            "leaked ghp_0123456789abcdef0123",
        ] {
            let redacted = sanitize_provider_diagnostic(secret_bearing);
            assert!(
                !redacted.contains("0123456789abcdef"),
                "{secret_bearing} -> {redacted}"
            );
        }
        assert_eq!(
            sanitize_provider_diagnostic("90% used · resets"),
            "90 used resets",
            "evidence keeps its narrow character set"
        );
    }

    #[test]
    fn provider_termination_reason_is_sanitized_and_bounded() {
        let input = format!("  relay\nclosed\0{}", "x".repeat(400));
        let termination = ProviderRunTermination::transport_failure(&input, 42);

        assert_eq!(
            termination.category,
            ProviderRunTerminationCategory::TransportFailure,
        );
        assert!(!termination.reason.chars().any(char::is_control));
        assert!(termination.reason.starts_with("relay closed"));
        assert_eq!(termination.reason.chars().count(), 256);
        assert_eq!(termination.timestamp_ms, 42);
    }

    #[test]
    fn empty_provider_termination_reason_uses_category_fallback() {
        assert_eq!(
            ProviderRunTermination::runtime_failure("\n\0", 1).reason,
            "provider runtime failed",
        );
    }

    #[test]
    fn process_signal_and_explicit_error_are_distinguishable() {
        let signal = ProviderRunTermination::signal("SIGTERM", 7);
        assert_eq!(signal.category, ProviderRunTerminationCategory::Signal);
        assert_eq!(
            signal.reason,
            "provider process terminated by signal SIGTERM"
        );

        let explicit = ProviderRunTermination::explicit_provider_error(
            "codex",
            "provider rejected request stderr=raw-stderr api_key=sk-live-secret prompt=private prompt command=rm -rf",
            8,
        );
        assert_eq!(
            explicit.category,
            ProviderRunTerminationCategory::ExplicitProviderError,
        );
        assert_eq!(explicit.timestamp_ms, 8);
        assert!(explicit.reason.contains("provider rejected request"));
        assert!(explicit.reason.contains("[redacted]"));
        assert!(!explicit.reason.contains("raw-stderr"));
        assert!(!explicit.reason.contains("sk-live-secret"));
        assert!(!explicit.reason.contains("private prompt"));
        assert!(!explicit.reason.contains("rm -rf"));
    }

    #[test]
    fn shared_secret_shapes_are_dropped_from_diagnostics() {
        let aws = format!("AKIA{}", "IOSFODNN7EXAMPLE");
        let pem = format!(
            "-----BEGIN {} KEY-----\n{}\n{}\n-----END {} KEY-----",
            "PRIVATE",
            "MIIEv".repeat(12),
            "QwIBADANBg".repeat(4),
            "PRIVATE",
        );
        let diagnostic = provider_launch_failure_diagnostic(
            "provider-run-2",
            &"launch failed",
            Some(&format!(
                "upload for {aws} via postgres://app:pa55word@db/app\nloaded {pem}\ndone"
            )),
        );
        assert!(
            diagnostic.ends_with(
                "upload for [redacted] via postgres://app:[redacted]db/app loaded [redacted] done"
            ),
            "{diagnostic}"
        );
    }

    #[test]
    fn empty_and_large_secret_bearing_evidence_stays_bounded() {
        let empty = ProviderRunTermination::explicit_provider_error("codex", "\n\0", 9);
        assert_eq!(empty.reason, "provider reported an explicit error");

        let unknown = ProviderRunTermination::unknown_process_exit(9);
        assert_eq!(unknown.category, ProviderRunTerminationCategory::Unknown);
        assert!(unknown.reason.contains("without an available status"));

        let large = ProviderRunTermination::explicit_provider_error(
            "codex",
            &format!(
                "authorization: Bearer {} stderr={} {}",
                "secret-token".repeat(20),
                "prompt-body".repeat(20),
                "x".repeat(500),
            ),
            10,
        );
        assert!(large.reason.chars().count() <= MAX_PROVIDER_TERMINATION_REASON_CHARS);
        assert!(!large.reason.contains("secret-token"));
        assert!(!large.reason.contains("prompt-body"));
    }

    #[test]
    fn provider_launch_failure_diagnostic_includes_only_sanitized_pty_tail() {
        let diagnostic = provider_launch_failure_diagnostic(
            "provider-run-1",
            &"codex_endpoint_unhealthy: timed out waiting for app-server",
            Some("bwrap: child setup failed api_key=sk-live-secret prompt=private prompt"),
        );

        assert!(diagnostic.contains("provider-run-1"));
        assert!(diagnostic.contains("managed PTY early-exit output"));
        assert!(diagnostic.contains("api_key[redacted]"));
        assert!(!diagnostic.contains("sk-live-secret"));
        assert!(!diagnostic.contains("private prompt"));
        assert!(!diagnostic.chars().any(char::is_control));
    }

    #[test]
    fn tool_schema_diagnostic_paths_are_not_redacted_while_tool_payloads_stay_redacted() {
        let schema_error = "Upstream request failed: [invalid_request_error] tools.62.custom.input_schema: input_schema does not support top-level oneOf";
        let sanitized = sanitize_provider_failure_message(schema_error);
        assert!(
            sanitized.contains(
                "tools.62.custom.input_schema: input_schema does not support top-level oneOf"
            ),
            "{sanitized}"
        );
        assert!(!sanitized.contains("[redacted]"), "{sanitized}");

        let payload_error =
            "provider error tool_output=private output api_key=sk-live-0123456789abcdef tools.0.secret=supersecret tools.0.prompt=private prompt text";
        let redacted = sanitize_provider_failure_message(payload_error);
        assert!(!redacted.contains("private output"), "{redacted}");
        assert!(!redacted.contains("0123456789abcdef"), "{redacted}");
        assert!(!redacted.contains("supersecret"), "{redacted}");
        assert!(!redacted.contains("private prompt text"), "{redacted}");
        assert!(redacted.contains("[redacted]"), "{redacted}");
    }

    #[test]
    fn row838_memory_limit_with_notice_surfaces_real_cause_and_who_set_it() {
        let small_machine = ProviderRunTermination::memory_limit_with_notice(
            3379 * 1024 * 1024,
            Some(
                "chariox: your process `opencode` was stopped: the machine ran out of memory (3 GB / 3.3 GB of the kernel's shared machine memory budget in use, 91% full, memory pressure 28%); this process held 614 MB; other processes on the machine hold 2.4 GB (kiosk 1.8 GB, chromium 512 MB).\n"
                    .into(),
            ),
            1234,
        );
        assert_eq!(
            small_machine.category,
            ProviderRunTerminationCategory::MemoryLimit
        );
        assert!(small_machine.reason.contains("machine ran out of memory"));
        assert!(small_machine
            .reason
            .contains("kernel's shared machine memory budget"));
        assert!(small_machine.reason.contains("this process held 614 MB"));
        assert!(small_machine.reason.contains("kiosk 1.8 GB"));
        assert!(!small_machine.reason.starts_with("chariox: "));
        assert!(!small_machine
            .reason
            .contains("provider process tree exceeded its memory limit"));
        assert_eq!(
            small_machine.failure.as_ref().map(|f| f.reason.as_str()),
            Some(small_machine.reason.as_str())
        );

        let owner_cap = ProviderRunTermination::memory_limit_with_notice(
            256 * 1024 * 1024,
            Some(
                "chariox: stopped this command at its owner-set memory cap of 256 MiB (260 MiB in use; set by the owner)\n"
                    .into(),
            ),
            1235,
        );
        assert_eq!(
            owner_cap.category,
            ProviderRunTerminationCategory::MemoryLimit
        );
        assert!(owner_cap.reason.contains("owner-set memory cap of 256 MiB"));
        assert!(owner_cap.reason.contains("set by the owner"));

        let fallback = ProviderRunTermination::memory_limit_with_notice(33554432, None, 10000);
        assert_eq!(
            fallback,
            ProviderRunTermination::memory_limit(33554432, 10000)
        );
    }
}
