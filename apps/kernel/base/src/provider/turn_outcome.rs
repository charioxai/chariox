//! How a turn ended, typed once: the outcome every client reads from the turn's
//! event, history and state.
//!
//! A failed turn gets its kind from the harness's own error (EA2-75). Chariox
//! reports the kind and retryability, preserving the harness's explicit
//! retryability when it supplies one. The reason carries a bounded, redacted
//! provider message.
//! It never retries or backs off a failed turn itself; a usage-limit stop is
//! recorded and resumed by the kernel (`usage_limit_runtime`), and the provider's
//! native behaviour stays as it is. A reader decides to retry or stop from `kind` and
//! `retryable` only; `reason` is for people.

use serde::{Deserialize, Serialize};

const DISPATCH_PREFIX: &str = "Provider prompt dispatch failed: ";
const SUBSTITUTABLE_PREFIX: &str = "Provider reported a substitutable resource limit: ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcomeKind {
    Completed,
    AnsweredInTurn,
    Cancelled,
    /// The kernel restarted while the turn ran and could not resume it.
    InterruptedByRestart,
    Overloaded,
    UsageLimit,
    SignInRequired,
    ProviderCrashed,
    Network,
    ModelRefused,
    StreamEnded,
    Other,
    /// A kind a newer kernel added; `reason` still says what happened.
    #[serde(other)]
    Unknown,
}

impl TurnOutcomeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::AnsweredInTurn => "answered in another turn",
            Self::Cancelled => "cancelled",
            Self::InterruptedByRestart => "interrupted by restart",
            Self::Unknown => "unknown",
            Self::Overloaded => "overloaded",
            Self::UsageLimit => "usage limit",
            Self::SignInRequired => "Sign-in required",
            Self::ProviderCrashed => "provider crashed",
            Self::Network => "network",
            Self::ModelRefused => "model refused",
            Self::StreamEnded => "stream ended early",
            Self::Other => "other",
        }
    }
}

// Match the key order of projected JSON snapshots as well as direct replies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOutcome {
    pub kind: TurnOutcomeKind,
    /// A redacted explanation for people.
    pub reason: String,
    /// A later attempt may succeed without anyone changing anything.
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_in_turn: Option<AnsweredTurnReceipt>,
}

/// The one answering turn, shared by delivery receipts and transcript navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredTurnReceipt {
    pub session_id: String,
    pub agent_id: String,
    pub prompt_id: String,
    pub task_id: String,
}

impl TurnOutcomeKind {
    fn headline(self) -> &'static str {
        match self {
            Self::Completed => "Turn completed",
            Self::AnsweredInTurn => "Answered in another turn",
            Self::Cancelled => "Turn cancelled",
            Self::InterruptedByRestart => "Interrupted by a restart",
            Self::Unknown => "Turn ended",
            Self::Overloaded => "Provider overloaded",
            Self::UsageLimit => "Usage limit reached",
            Self::SignInRequired => "Sign-in required",
            Self::ProviderCrashed => "Provider stopped unexpectedly",
            Self::Network => "Network problem",
            Self::ModelRefused => "The model refused the request",
            Self::StreamEnded => "The provider stopped before finishing the reply",
            Self::Other => "Provider error",
        }
    }
}

impl TurnOutcome {
    pub fn answered_in_turn(receipt: AnsweredTurnReceipt) -> Self {
        Self {
            kind: TurnOutcomeKind::AnsweredInTurn,
            reason: String::new(),
            retryable: false,
            answered_in_turn: Some(receipt),
        }
    }
    /// One line for event summaries, such as `overloaded, retryable`.
    pub fn summary(&self) -> String {
        let retry = if self.retryable {
            "retryable"
        } else {
            "not retryable"
        };
        format!("{}, {retry}", self.kind.label())
    }

    pub fn completed() -> Self {
        Self::of(TurnOutcomeKind::Completed, false, "")
    }

    pub fn cancelled() -> Self {
        Self::of(TurnOutcomeKind::Cancelled, false, "")
    }

    /// The kernel restarted and could not resume the turn; sending the request
    /// again continues the same conversation.
    pub fn interrupted_by_restart(reason: &str) -> Self {
        Self::new(TurnOutcomeKind::InterruptedByRestart, true, reason)
    }

    /// The outcome of a settled turn: its status, and for a failed turn the
    /// failure the provider reported.
    pub fn settled(
        status: crate::git_observer::CompletedTurnSettlementStatus,
        failure: Option<Self>,
    ) -> Self {
        use crate::git_observer::CompletedTurnSettlementStatus as Status;
        match status {
            Status::Completed => Self::completed(),
            Status::Cancelled => Self::cancelled(),
            Status::Failed => {
                failure.unwrap_or_else(|| Self::of(TurnOutcomeKind::Other, false, ""))
            }
        }
    }

    /// `completed` and `cancelled` are how a turn ends, not errors.
    pub fn is_error(&self) -> bool {
        !matches!(
            self.kind,
            TurnOutcomeKind::Completed
                | TurnOutcomeKind::AnsweredInTurn
                | TurnOutcomeKind::Cancelled
        )
    }

    /// How a turn that ends with this outcome is settled: a turn a person
    /// stopped is cancelled, not failed.
    pub fn settlement_status(&self) -> crate::git_observer::CompletedTurnSettlementStatus {
        if self.kind == TurnOutcomeKind::AnsweredInTurn {
            crate::git_observer::CompletedTurnSettlementStatus::Completed
        } else if self.is_error() {
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        } else {
            crate::git_observer::CompletedTurnSettlementStatus::Cancelled
        }
    }

    fn of(kind: TurnOutcomeKind, retryable: bool, reason: &str) -> Self {
        Self {
            kind,
            retryable,
            reason: reason.to_string(),
            answered_in_turn: None,
        }
    }

    /// What the user does next. Chariox retries nothing, so this only says
    /// what to change before sending the request again.
    fn recovery(&self) -> &'static str {
        match (self.kind, self.retryable) {
            (TurnOutcomeKind::Completed | TurnOutcomeKind::AnsweredInTurn | TurnOutcomeKind::Cancelled, _) => "",
            (TurnOutcomeKind::InterruptedByRestart, _) => {
                "Check the agent's work, then send the request again; the agent continues the same conversation."
            }
            (TurnOutcomeKind::Overloaded, true) => {
                "Try again in a moment or choose another model."
            }
            (TurnOutcomeKind::Overloaded, false) => {
                "Choose another model, then send the request again."
            }
            (TurnOutcomeKind::UsageLimit, true) => {
                "The provider is rate limiting requests; wait a minute, then send the request again."
            }
            (TurnOutcomeKind::UsageLimit, false) => {
                "Wait for the limit to reset or choose another model or account, then send the request again."
            }
            (TurnOutcomeKind::SignInRequired, _) => {
                if self.reason.to_lowercase().contains("verif") {
                    "Complete the provider's account verification in your browser, then send the request again."
                } else {
                    "Sign in again in Provider Accounts, then send the request again."
                }
            }
            (TurnOutcomeKind::ProviderCrashed, _) => {
                "The provider process ended; send the request again to start it."
            }
            (TurnOutcomeKind::Network, _) => {
                "Check the connection to the provider, then send the request again."
            }
            (TurnOutcomeKind::StreamEnded, _)
            | (TurnOutcomeKind::Other | TurnOutcomeKind::Unknown, true) => "Send the request again.",
            (TurnOutcomeKind::ModelRefused, _) => {
                if is_tool_schema_refusal(&self.reason.to_lowercase()) {
                    "The model rejected a tool input schema; disable the incompatible tool or choose another model, then send the request again."
                } else {
                    "Change the request or choose another model."
                }
            }
            (TurnOutcomeKind::Other | TurnOutcomeKind::Unknown, false) => {
                "Check the provider account and model settings, then send the request again."
            }
        }
    }

    /// The transcript line every client shows. Adapter diagnostics enter only
    /// through classification; kernel-authored reasons can name a missing workspace.
    pub fn notice(&self) -> String {
        self.notice_with(self.recovery())
    }

    /// The line of a usage-limit turn the kernel resumes by itself, in place of asking the person
    /// to send the request again. `reset` is the clock time the resume is due, when the provider
    /// named one.
    pub fn notice_resuming(&self, reset: Option<&str>) -> String {
        match reset {
            Some(at) => self.notice_with(&format!("Resumes automatically at {at}.")),
            None => self.notice_with("Resumes automatically when usage is back."),
        }
    }

    fn notice_with(&self, recovery: &str) -> String {
        let mut reason = if self.reason.is_empty() {
            format!("{}.", self.kind.headline())
        } else {
            self.reason.clone()
        };
        if !recovery.is_empty() && !reason.ends_with(['.', '?', '!']) {
            reason.push('.');
        }
        format!("{reason} {recovery}").trim_end().to_string()
    }

    /// A kernel-authored explanation, such as a removed workspace or worker.
    pub fn new(kind: TurnOutcomeKind, retryable: bool, reason: &str) -> Self {
        Self::of(
            kind,
            retryable,
            &crate::secret_redaction::redact_secrets(reason),
        )
    }

    /// Use the product explanation when the provider supplied no message.
    pub fn provider_failure(kind: TurnOutcomeKind, retryable: bool) -> Self {
        let reason = match kind {
            TurnOutcomeKind::Completed
            | TurnOutcomeKind::AnsweredInTurn
            | TurnOutcomeKind::Cancelled => "",
            TurnOutcomeKind::InterruptedByRestart => "Chariox restarted during this turn.",
            TurnOutcomeKind::Overloaded => "The provider is at capacity.",
            TurnOutcomeKind::UsageLimit => "The provider's usage limit was reached.",
            TurnOutcomeKind::SignInRequired => "The provider needs you to sign in.",
            TurnOutcomeKind::ProviderCrashed => "The provider process stopped unexpectedly.",
            TurnOutcomeKind::Network => "The connection to the provider was interrupted.",
            TurnOutcomeKind::ModelRefused => "The model refused the request.",
            TurnOutcomeKind::StreamEnded => "The provider stopped before finishing the reply.",
            TurnOutcomeKind::Other | TurnOutcomeKind::Unknown => {
                "The provider could not complete this request."
            }
        };
        Self::of(kind, retryable, reason)
    }

    /// The provider's process ran but answered no request, so the kernel ended the reply.
    pub fn provider_unresponsive(provider: &str) -> Self {
        let name = super::descriptors::provider_descriptor_for_launch_id(provider)
            .map_or("The provider", |descriptor| descriptor.display_name);
        Self::of(
            TurnOutcomeKind::StreamEnded,
            true,
            &format!("{name} stopped responding, so Chariox stopped this reply."),
        )
    }

    /// Types a prompt admission failure (before a turn starts) into a public,
    /// bounded, redacted `TurnOutcome`.
    pub fn from_admission_error(adapter_key: &str, error: &crate::error::DaemonError) -> Self {
        use crate::error::{DaemonError, ProviderProfileRefusal};
        match error {
            DaemonError::ProviderProfileRefused { reason, .. } => {
                let kind = match reason {
                    ProviderProfileRefusal::UsageExhausted => TurnOutcomeKind::UsageLimit,
                    ProviderProfileRefusal::Unavailable
                    | ProviderProfileRefusal::Unverified
                    | ProviderProfileRefusal::Unauthenticated => TurnOutcomeKind::SignInRequired,
                };
                Self::provider_failure_for_message(
                    kind,
                    false,
                    &redact_local_paths(&error.to_string()),
                )
            }
            DaemonError::ProviderRefusal { message } => {
                Self::classify(adapter_key, &redact_local_paths(message))
            }
            DaemonError::ProviderProtocol { .. } if is_unresponsive_provider_error(error) => {
                Self::provider_unresponsive(adapter_key)
            }
            DaemonError::ProviderProtocol { .. } => Self::provider_failure_for_message(
                TurnOutcomeKind::Other,
                false,
                &crate::terminal::user_facing_dispatch_failure(error),
            ),
            DaemonError::ProviderExecutableNotFound { adapter_key, .. } => {
                Self::provider_failure_for_message(
                    TurnOutcomeKind::Other,
                    false,
                    &format!("Provider `{adapter_key}` executable is unavailable."),
                )
            }
            DaemonError::PathOutsideWorktree { .. }
            | DaemonError::FilesystemCapabilityFailed { .. }
            | DaemonError::FileEditFailed { .. }
            | DaemonError::GitCapabilityFailed { .. } => Self::provider_failure_for_message(
                TurnOutcomeKind::Other,
                false,
                "The agent workspace is unavailable.",
            ),
            DaemonError::PtySpawn { .. } => Self::provider_failure_for_message(
                TurnOutcomeKind::ProviderCrashed,
                true,
                "The provider process could not start.",
            ),
            DaemonError::LocalTransport { message, .. }
            | DaemonError::RelayTransport { message, .. }
            | DaemonError::ExternalRequestFailed { message, .. }
            | DaemonError::NoRemoteKernelAvailable { message, .. }
            | DaemonError::VaultUnlock { message, .. }
            | DaemonError::MachineRequest { message, .. } => {
                Self::classify(adapter_key, &redact_local_paths(message))
            }
            _ => Self::classify(adapter_key, &redact_local_paths(&error.to_string())),
        }
    }

    /// Types a harness error from the code its adapter framed (see
    /// `provider_coded_failure_text`), then from the words of the error.
    pub fn classify(adapter_key: &str, text: &str) -> Self {
        let text = text.trim_start();
        let text = text.strip_prefix(DISPATCH_PREFIX).unwrap_or(text);
        let text = text.strip_prefix(SUBSTITUTABLE_PREFIX).unwrap_or(text);
        let text = text
            .strip_prefix("Provider reported a terminal model error: ")
            .unwrap_or(text);
        let text = text
            .strip_prefix("Provider reported a resource limit: ")
            .unwrap_or(text);
        let text = text.trim_start_matches('⚠').trim_start();
        if adapter_key == "opencode" && text == super::opencode_runtime::NATIVE_PERMISSION_DENIED {
            return Self::cancelled();
        }
        let failure = if let Some((code, message, native_retryable)) =
            super::prompt_signals::split_coded_failure(text)
        {
            let mut failure = if let Some((cause, retryable)) = failure_for_code(code, message) {
                Self::provider_failure_for_message(cause, retryable, message)
            } else {
                Self::classify_words(adapter_key, message)
            };
            if let Some(retryable) = native_retryable {
                failure.retryable = retryable;
            }
            failure
        } else if let Some(outcome) = classify_raw_api_status_error(text) {
            outcome
        } else {
            Self::classify_words(adapter_key, text)
        };
        crate::logging::info_with_fields(
            "daemon.provider",
            "provider reported a turn failure",
            serde_json::json!({"adapter_key": adapter_key, "kind": failure.kind}),
        );
        failure
    }

    fn classify_words(adapter_key: &str, message: &str) -> Self {
        let normalized = message.to_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|needle| normalized.contains(needle));
        let (cause, retryable) = if reports_overload(&normalized) {
            (TurnOutcomeKind::Overloaded, true)
        } else if super::renewal_failure::renewal_failed(adapter_key, message)
            || has(&[
                "please run /login",
                "invalid api key",
                "not logged in",
                "not signed in",
                "not authenticated",
                "log in again",
                "sign in again",
                "login required",
                "authentication required",
                "invalid authentication",
                "unauthorized",
                "verification required",
                "verify your account",
            ])
        {
            (TurnOutcomeKind::SignInRequired, false)
        } else if super::prompt_signals::text_reports_resource_limit(message) {
            (TurnOutcomeKind::UsageLimit, rate_limit_clears(&normalized))
        } else if model_refusal(&normalized) || is_tool_schema_refusal(&normalized) {
            (TurnOutcomeKind::ModelRefused, false)
        } else if has(&[
            "stream ended before",
            "closed its stream before",
            "stream ended early",
            "stream ended without",
            "stopped responding",
            "stopped without sending a reply",
            "stopped before finishing the reply",
            "finished without sending a reply",
        ]) {
            (TurnOutcomeKind::StreamEnded, true)
        } else if is_opencode_local_server_stall(adapter_key, &normalized) {
            return Self::provider_unresponsive(adapter_key);
        } else if has(&[
            "exited before",
            "exited unexpectedly",
            "provider process exited",
            "stopped unexpectedly",
            "terminated by signal",
            "crashed",
        ]) {
            (TurnOutcomeKind::ProviderCrashed, true)
        } else if has(&[
            "connection refused",
            "connection reset",
            "connection closed",
            "connection error",
            "connection failed",
            "error sending request",
            "failed to connect",
            "unable to connect",
            "econnrefused",
            "econnreset",
            "enotfound",
            "etimedout",
            "dns error",
            "timed out",
            "took too long",
            "network is unreachable",
            "waiting for network",
            "stream disconnected",
            "stream closed before",
            "routing discovery failed",
            "fetch failed",
            "socket hang up",
        ]) {
            (TurnOutcomeKind::Network, true)
        } else {
            (TurnOutcomeKind::Other, false)
        };
        Self::provider_failure_for_message(cause, retryable, message)
    }

    fn provider_failure_for_message(
        cause: TurnOutcomeKind,
        retryable: bool,
        message: &str,
    ) -> Self {
        if matches!(
            cause,
            TurnOutcomeKind::Completed | TurnOutcomeKind::Cancelled
        ) {
            return Self::provider_failure(cause, retryable);
        }
        let reason = match message.trim() {
            "Codex turn failed"
            | "Codex reported an unknown error"
            | "Provider ended the turn with an API error"
            | "provider reported an explicit error" => String::new(),
            message => super::termination::sanitize_provider_failure_message(message),
        };
        if reason.is_empty() {
            Self::provider_failure(cause, retryable)
        } else {
            Self::of(cause, retryable, &reason)
        }
    }
}

fn classify_raw_api_status_error(message: &str) -> Option<TurnOutcome> {
    let trimmed = message.trim().trim_start_matches('⚠').trim_start();
    let normalized = trimmed.to_lowercase();
    let has_raw_code_wrapper = normalized.contains("(code 400)")
        || normalized.contains("(code 401)")
        || normalized.contains("(code 403)")
        || normalized.contains("(code 404)")
        || normalized.contains("(code 409)")
        || normalized.contains("(code 429)")
        || normalized.contains("(code 500)")
        || normalized.contains("(code 503)")
        || normalized.contains("(code 504)")
        || normalized.contains("requested entity was not found");
    if !has_raw_code_wrapper {
        return None;
    }
    if normalized.starts_with("unauthenticated")
        || normalized.starts_with("permission_denied")
        || normalized.contains("(code 401)")
        || normalized.contains("(code 403)")
    {
        return Some(TurnOutcome::of(
            TurnOutcomeKind::SignInRequired,
            false,
            "The provider rejected this account's authorization.",
        ));
    }
    if normalized.starts_with("not_found")
        || normalized.contains("(code 404)")
        || normalized.contains("requested entity was not found")
    {
        return Some(TurnOutcome::of(
            TurnOutcomeKind::Other,
            false,
            "The provider could not find the requested model or account resource.",
        ));
    }
    if normalized.starts_with("resource_exhausted") || normalized.contains("(code 429)") {
        let retryable = rate_limit_clears(&normalized);
        let base = TurnOutcome::provider_failure(TurnOutcomeKind::UsageLimit, retryable);
        let reason = match extract_reset_clause(trimmed) {
            Some(reset_clause) => format!("{} {reset_clause}", base.reason),
            None => base.reason,
        };
        return Some(TurnOutcome::of(
            TurnOutcomeKind::UsageLimit,
            retryable,
            &reason,
        ));
    }
    if normalized.starts_with("unavailable") || normalized.contains("(code 503)") {
        return Some(TurnOutcome::provider_failure(
            TurnOutcomeKind::Overloaded,
            true,
        ));
    }
    if normalized.starts_with("deadline_exceeded") || normalized.contains("(code 504)") {
        return Some(TurnOutcome::of(
            TurnOutcomeKind::Network,
            true,
            "The request to the provider timed out.",
        ));
    }
    if normalized.starts_with("internal") || normalized.contains("(code 500)") {
        return Some(TurnOutcome::of(
            TurnOutcomeKind::Other,
            true,
            "The provider returned an internal server error.",
        ));
    }
    if normalized.starts_with("invalid_argument")
        || normalized.starts_with("failed_precondition")
        || normalized.contains("(code 400)")
    {
        return Some(TurnOutcome::of(
            TurnOutcomeKind::ModelRefused,
            false,
            "The provider rejected this request.",
        ));
    }
    if normalized.starts_with("aborted") || normalized.contains("(code 409)") {
        return Some(TurnOutcome::of(
            TurnOutcomeKind::Other,
            true,
            "The provider aborted this request.",
        ));
    }
    None
}

/// Preserves a parseable reset clause (for example `Resets in 4h28m12s.` or
/// `Resets 4pm (UTC).`) from a raw 429/RESOURCE_EXHAUSTED error without leaking
/// status codes or wire jargon into the user-facing reason.
fn extract_reset_clause(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let start = lower.find("resets ")?;
    let tail = text[start..].trim();
    let clause = tail.lines().next()?.trim();
    let clause = clause
        .split_once(". ")
        .map_or(clause, |(head, _)| head)
        .trim_end_matches(['.', '!', ';', ','])
        .trim();
    if clause.is_empty() || clause.len() > 80 {
        return None;
    }
    let upper = clause.to_ascii_uppercase();
    if upper.contains("RESOURCE_EXHAUSTED")
        || upper.contains("429")
        || upper.contains("CODE ")
        || clause.contains('⚠')
    {
        return None;
    }
    // Reference timestamp only checks whether the reset time syntax is parseable.
    super::usage_limit_reset_at_ms(clause, 1_700_000_000_000)?;
    let mut chars = clause.chars();
    let first = chars.next()?.to_ascii_uppercase();
    Some(format!("{first}{}.", chars.as_str()))
}

fn is_opencode_local_server_stall(adapter_key: &str, normalized: &str) -> bool {
    adapter_key == "opencode"
        && (normalized.contains("provider protocol `")
            || normalized.contains("opencode request failed"))
        && is_provider_stall_text(normalized)
}

fn is_provider_stall_text(normalized: &str) -> bool {
    [
        "resource temporarily unavailable",
        "(os error 11)",
        "would block",
        "timed out",
        "etimedout",
        "took too long",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

fn is_local_transport_disconnect_text(normalized: &str) -> bool {
    [
        "connection closed before response header",
        "connection refused",
        "econnrefused",
        "connection reset",
        "econnreset",
        "connection aborted",
        "broken pipe",
        "unexpected eof",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// A provider's own server or process left a request unanswered. A tool server that did not
/// connect in time is not the provider's silence.
pub fn is_unresponsive_provider_error(error: &crate::error::DaemonError) -> bool {
    matches!(
        error,
        crate::error::DaemonError::ProviderProtocol { message, .. } if {
            let normalized = message.to_lowercase();
            !normalized.contains("mcp server")
                && (is_provider_stall_text(&normalized)
                    || normalized.contains("stopped responding"))
        }
    )
}

/// Before a prompt is written, a stalled or vanished local `opencode serve`
/// process can be retired and replaced transparently on an idle managed run.
pub fn is_opencode_idle_prewrite_transport_error(error: &crate::error::DaemonError) -> bool {
    matches!(
        error,
        crate::error::DaemonError::ProviderProtocol { message, .. } if {
            let normalized = message.to_lowercase();
            is_provider_stall_text(&normalized)
                || is_local_transport_disconnect_text(&normalized)
        }
    )
}

fn redact_local_paths(text: &str) -> String {
    text.split_whitespace()
        .map(redact_local_path_token)
        .collect::<Vec<_>>()
        .join(" ")
}

fn redact_local_path_token(token: &str) -> String {
    if let Some(redacted) = redact_wrapped_local_path(token) {
        return redacted;
    }
    for (eq_idx, _) in token.match_indices('=') {
        if let Some(redacted) = redact_wrapped_local_path(&token[eq_idx + 1..]) {
            return format!("{}={redacted}", &token[..eq_idx]);
        }
    }
    token.to_owned()
}

fn redact_wrapped_local_path(token: &str) -> Option<String> {
    const WRAP: &[char] = &[
        '"', '\'', '`', '(', ')', '[', ']', '{', '}', ',', ';', ':', '.',
    ];
    let trimmed_start = token.trim_start_matches(WRAP);
    let prefix_len = token.len() - trimmed_start.len();
    let core = trimmed_start.trim_end_matches(WRAP);
    let suffix_len = trimmed_start.len() - core.len();
    if is_local_filesystem_path(core) {
        let prefix = &token[..prefix_len];
        let suffix = &token[token.len() - suffix_len..];
        Some(format!("{prefix}[redacted]{suffix}"))
    } else {
        None
    }
}

fn is_local_filesystem_path(value: &str) -> bool {
    if value.contains("://") {
        return false;
    }
    if value.starts_with("~/") {
        return value.len() > 2;
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return true;
    }
    const UNIX_ROOTS: &[&str] = &[
        "/Users/",
        "/home/",
        "/root/",
        "/tmp/",
        "/var/",
        "/etc/",
        "/opt/",
        "/private/",
        "/Volumes/",
        "/usr/",
        "/bin/",
        "/sbin/",
        "/lib/",
        "/proc/",
        "/sys/",
        "/run/",
        "/mnt/",
        "/srv/",
    ];
    UNIX_ROOTS.iter().any(|root| value.starts_with(root))
}

fn is_tool_schema_refusal(normalized: &str) -> bool {
    normalized.contains("custom.input_schema")
        || (normalized.contains("input_schema")
            && [
                "invalid",
                "json schema",
                "oneof",
                "anyof",
                "allof",
                "draft 2020-12",
                "unsupported",
            ]
            .iter()
            .any(|needle| normalized.contains(needle)))
}

fn model_refusal(normalized: &str) -> bool {
    [
        "model refused",
        "unsupported model",
        "invalid model",
        "model access denied",
        "model_not_found",
        "model not found",
        "model does not exist",
        "model is not supported",
        "model rejected",
        "terminal model error",
        "blocked by policy",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

fn reports_overload(normalized: &str) -> bool {
    [
        "overloaded",
        "at capacity",
        "http 529",
        "status 529",
        "api error: 529",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// A plain HTTP 429 or per-minute rate limit clears by itself; an exhausted
/// plan or balance does not.
fn rate_limit_clears(normalized: &str) -> bool {
    let transient = [
        "not your usage limit",
        "temporarily limiting",
        "per-minute",
        "per minute",
        "too many requests",
    ];
    let exhausted = [
        "hit your",
        "usage limit",
        "usage allowance",
        "session limit",
        "monthly limit",
        "quota",
        "credit",
        "billing",
        "spend limit",
        "balance",
    ];
    transient.iter().any(|word| normalized.contains(word))
        || !exhausted.iter().any(|word| normalized.contains(word))
}

/// Codex `codexErrorInfo` variants (snake case), Claude `StopFailure` kinds and
/// OpenCode error names, by the code each adapter frames.
fn failure_for_code(code: &str, message: &str) -> Option<(TurnOutcomeKind, bool)> {
    use TurnOutcomeKind::*;
    if let Some(status) = code
        .strip_prefix("http_status_")
        .and_then(|s| s.parse::<u16>().ok())
    {
        if super::renewal_failure::renewal_failed("codex", message) {
            return Some((SignInRequired, false));
        }
        return Some(match status {
            408 | 500..=599 => (Network, true),
            400 | 403
                if model_refusal(&message.to_lowercase())
                    || is_tool_schema_refusal(&message.to_lowercase()) =>
            {
                (ModelRefused, false)
            }
            _ => (Other, false),
        });
    }
    Some(match code {
        "server_overloaded" | "flex_unavailable" | "policy_capacity_unavailable" => {
            (Overloaded, true)
        }
        "usage_limit_exceeded" | "billing_error" | "session_budget_exceeded" => (UsageLimit, false),
        "message_aborted" => (Cancelled, false),
        "rate_limit_exceeded" | "rate_limit" => {
            (UsageLimit, rate_limit_clears(&message.to_lowercase()))
        }
        "unauthorized"
        | "authentication_failed"
        | "oauth_org_not_allowed"
        | "provider_auth_error"
        | "provider_authentication_failed"
        | "refresh_token_invalidated" => (SignInRequired, false),
        "http_connection_failed"
        | "response_stream_connection_failed"
        | "response_stream_disconnected"
        | "response_too_many_failed_attempts" => {
            // Older app-server errors can omit the HTTP status detail.
            if super::renewal_failure::renewal_failed("codex", message) {
                (SignInRequired, false)
            } else {
                (Network, true)
            }
        }
        "internal_server_error" | "server_error" => {
            if reports_overload(&message.to_lowercase()) {
                (Overloaded, true)
            } else {
                (Other, true)
            }
        }
        "model_refused"
        | "model_not_found"
        | "too_many_denials"
        | "bio_policy"
        | "cyber_policy"
        | "misalignment_policy_violation" => (ModelRefused, false),
        "stream_ended_early" => (StreamEnded, true),
        "bad_request" | "invalid_request" => {
            if is_tool_schema_refusal(&message.to_lowercase()) {
                (ModelRefused, false)
            } else {
                (Other, false)
            }
        }
        "context_window_exceeded"
        | "invalid_prompt"
        | "active_turn_not_steerable"
        | "max_output_tokens"
        | "sandbox_error"
        | "thread_rollback_failed" => (Other, false),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderRunTermination;

    #[test]
    fn process_exits_and_transport_losses_are_typed_without_any_text() {
        // A known exit status is named in the outcome; it is the one crash path that does.
        let exited = ProviderRunTermination::process_exit(17, 1)
            .failure
            .expect("typed crash");
        assert_eq!(exited.kind, TurnOutcomeKind::ProviderCrashed);
        assert!(exited.retryable);
        assert_eq!(exited.reason, "Provider CLI exited with status 17.");
        for termination in [
            ProviderRunTermination::signal("SIGKILL", 1),
            ProviderRunTermination::unknown_process_exit(1),
        ] {
            let failure = termination.failure.expect("typed crash");
            assert_eq!(failure.kind, TurnOutcomeKind::ProviderCrashed);
            assert!(failure.retryable);
            // The exit status and signal stay in the termination record and the log.
            assert_eq!(failure.reason, "The provider process stopped unexpectedly.");
        }
        // A lost host or an unobserved exit carries a written explanation, which the person and
        // the parent agent need: only a raw exit status or signal is replaced by the calm text.
        let lost = ProviderRunTermination::host_lost("The machine hosting the run was lost", 1)
            .failure
            .expect("typed crash");
        assert_eq!(lost.kind, TurnOutcomeKind::ProviderCrashed);
        assert_eq!(lost.reason, "The machine hosting the run was lost");
        let failure = ProviderRunTermination::transport_failure("relay closed", 1)
            .failure
            .expect("typed network loss");
        assert_eq!(failure.kind, TurnOutcomeKind::Network);
        assert!(failure.retryable);
    }

    /// Row 1509: the kernel ends a reply whose provider answers nothing, and says so in the
    /// provider's own name with one next step. A tool server that stayed away is not that.
    #[test]
    fn a_silent_provider_is_named_and_a_missing_tool_server_is_not_called_silent() {
        let protocol = |message: &str| crate::error::DaemonError::ProviderProtocol {
            provider_run_id: "run-1".into(),
            operation: "turn/start",
            message: message.into(),
        };
        for (provider, name, message) in [
            (
                "opencode",
                "OpenCode",
                "Resource temporarily unavailable (os error 11)",
            ),
            (
                "codex",
                "Codex",
                "timed out waiting for Codex app-server after 30s",
            ),
            ("codex", "Codex", "Codex took too long to start."),
            (
                "codex",
                "Codex",
                "Codex took too long to answer this request.",
            ),
            (
                "antigravity",
                "Antigravity",
                "Antigravity took too long to answer while starting this turn.",
            ),
            (
                "antigravity",
                "Antigravity",
                "Antigravity took too long to answer this request.",
            ),
        ] {
            let error = protocol(message);
            assert!(is_unresponsive_provider_error(&error), "{message}");
            let told = crate::terminal::provider_dispatch_failure(provider, &error)
                .expect("the person is told");
            assert_eq!(
                (told.kind, told.retryable, told.notice()),
                (
                    TurnOutcomeKind::StreamEnded,
                    true,
                    format!("{name} stopped responding, so Chariox stopped this reply. Send the request again.")
                )
            );
            assert_eq!(told, TurnOutcome::from_admission_error(provider, &error));
            assert_eq!(
                ProviderRunTermination::unresponsive_provider(provider, "poll timed out", 1)
                    .failure,
                Some(told)
            );
        }
        for message in [
            "timed out waiting for OpenCode MCP server `files` to become connected",
            "required MCP servers failed to initialize: files: timed out handshaking with MCP server",
            "OpenCode returned HTTP 500",
            "Connection refused (os error 111)",
        ] {
            assert!(!is_unresponsive_provider_error(&protocol(message)), "{message}");
        }
    }

    #[test]
    fn provider_failure_outcomes_keep_bounded_redacted_details() {
        for (text, kind, retryable, reason) in [
            (
                "Codex error [server_overloaded]: Selected model is at capacity.",
                TurnOutcomeKind::Overloaded,
                true,
                "Selected model is at capacity.",
            ),
            (
                "Codex error [unauthorized]: The session expired.",
                TurnOutcomeKind::SignInRequired,
                false,
                "The session expired.",
            ),
            (
                "Codex error [stream_ended_early]: Upstream closed the response.",
                TurnOutcomeKind::StreamEnded,
                true,
                "Upstream closed the response.",
            ),
            (
                "Codex error [other]: Something odd happened.",
                TurnOutcomeKind::Other,
                false,
                "Something odd happened.",
            ),
            (
                "Codex error [other]: ",
                TurnOutcomeKind::Other,
                false,
                "The provider could not complete this request.",
            ),
        ] {
            let outcome = TurnOutcome::classify("codex", text);
            assert_eq!(
                (outcome.kind, outcome.retryable, outcome.reason.as_str()),
                (kind, retryable, reason)
            );
        }
        let secret = "sk-ant-abcdefghijklmnop0123456789";
        let capture = crate::logging::capture::start();
        let diagnostic =
            format!("API Error: 500 request failed for Authorization: Bearer {secret}");
        let outcome = TurnOutcome::classify("claude", &diagnostic);
        assert!(outcome.reason.contains("API Error: 500"));
        assert!(outcome.reason.contains("[redacted]"));
        assert!(!outcome.notice().contains(secret));
        let records = capture.records();
        assert!(records
            .iter()
            .any(|record| record.contains("provider reported a turn failure")));
        assert!(records.iter().all(|record| !record.contains(secret)));
    }

    #[test]
    fn an_interrupted_worker_admission_notice_says_once_to_check_the_work_before_sending_again() {
        let notice = TurnOutcome::new(
            TurnOutcomeKind::InterruptedByRestart,
            false,
            "Worker kernel k restarted while starting this turn, so it may have partly run.",
        )
        .notice();
        assert_eq!(
            notice,
            "Worker kernel k restarted while starting this turn, so it may have partly run. Check the agent's work, then send the request again; the agent continues the same conversation."
        );
    }

    #[test]
    fn provider_failure_notice_has_an_explanation_and_recovery() {
        let outcome = TurnOutcome::provider_failure(TurnOutcomeKind::Overloaded, true);
        assert_eq!(
            outcome.notice(),
            "The provider is at capacity. Try again in a moment or choose another model."
        );
    }

    #[test]
    fn claude_usage_limit_preserves_redacted_reset_detail_for_people() {
        let outcome = TurnOutcome::classify(
            "claude",
            "Claude StopFailure [rate_limit]: You've hit your weekly limit · resets Oct 28, 9pm (UTC)",
        );
        assert_eq!(outcome.kind, TurnOutcomeKind::UsageLimit);
        assert!(!outcome.retryable);
        assert_eq!(
            outcome.reason,
            "You've hit your weekly limit · resets Oct 28, 9pm (UTC)"
        );

        let secret = TurnOutcome::classify(
            "claude",
            "Claude StopFailure [rate_limit]: weekly limit · resets sk-ant-abcdefghijklmnop0123456789",
        );
        assert!(secret.reason.contains("weekly limit"));
        assert!(!secret.notice().contains("sk-ant-"));

        let long = format!(
            "Claude StopFailure [rate_limit]: weekly limit · resets {}",
            "漢字".repeat(600)
        );
        let bounded = TurnOutcome::classify("claude", &long);
        assert_eq!(bounded.reason.chars().count(), 512);
    }

    #[test]
    fn admission_errors_classify_and_redact_secrets_paths_and_length() {
        use crate::error::{DaemonError, ProviderProfileRefusal};

        let exhausted = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::ProviderProfileRefused {
                reason: ProviderProfileRefusal::UsageExhausted,
                provider: "codex".into(),
                account_name: "Copied account 30fea6f9".into(),
                requester: None,
                usage: None,
            },
        );
        assert_eq!(exhausted.kind, TurnOutcomeKind::UsageLimit);
        assert!(!exhausted.retryable);
        assert!(exhausted.reason.contains("usage allowance is exhausted"));

        let unauth = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::ProviderProfileRefused {
                reason: ProviderProfileRefusal::Unauthenticated,
                provider: "codex".into(),
                account_name: "default".into(),
                requester: None,
                usage: None,
            },
        );
        assert_eq!(unauth.kind, TurnOutcomeKind::SignInRequired);
        assert!(!unauth.retryable);

        let wrapped_usage = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "codex account `work`: usage allowance is exhausted; select another account in Provider Accounts".into(),
            },
        );
        assert_eq!(wrapped_usage.kind, TurnOutcomeKind::UsageLimit);
        assert!(!wrapped_usage.retryable);

        let model_refused = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "unsupported model `bad-model`".into(),
            },
        );
        assert_eq!(model_refused.kind, TurnOutcomeKind::ModelRefused);

        let secret = "sk-ant-abcdefghijklmnop0123456789";
        let leaky = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::LocalTransport {
                operation: "submit prompt",
                message: format!(
                    "please run /login: failed to read `/root/.chariox/codex/auth.json` with Authorization: Bearer {secret}"
                ),
            },
        );
        assert_eq!(leaky.kind, TurnOutcomeKind::SignInRequired);
        assert!(!leaky.reason.contains(secret), "{}", leaky.reason);
        assert!(!leaky.reason.contains("/root/.chariox"), "{}", leaky.reason);
        assert!(leaky.reason.contains("[redacted]"), "{}", leaky.reason);
        assert!(leaky.reason.contains("/login"), "{}", leaky.reason);

        let missing_bin = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::ProviderExecutableNotFound {
                adapter_key: "codex".into(),
                executable: "/Users/alice/.local/bin/codex".into(),
            },
        );
        assert!(!missing_bin.reason.contains("/Users/alice"));
        assert!(missing_bin.reason.contains("codex"));

        let long = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "x".repeat(800),
            },
        );
        assert_eq!(long.reason.chars().count(), 512);
    }

    #[test]
    fn admission_errors_redact_local_paths_attached_after_equals() {
        use crate::error::DaemonError;

        let outcome = TurnOutcome::from_admission_error(
            "codex",
            &DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "failed to read path=/root/.chariox/codex/auth.json --config=\"/Users/alice/.codex/config.toml\", setting=\"HOME=/home/bob/.local\" home=~/secret/file win=C:\\Users\\alice\\auth.json url=https://example.com/a action=/login".into(),
            },
        );
        for leaked in [
            "/root/.chariox",
            "/Users/alice",
            "/home/bob",
            "~/secret/file",
            "C:\\Users\\alice",
        ] {
            assert!(
                !outcome.reason.contains(leaked),
                "expected `{leaked}` to be redacted in `{}`",
                outcome.reason
            );
        }
        assert!(
            outcome.reason.contains("path=[redacted]"),
            "{}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("--config=\"[redacted]\","),
            "{}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("setting=\"HOME=[redacted]\""),
            "{}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("home=[redacted]"),
            "{}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("win=[redacted]"),
            "{}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("url=https://example.com/a"),
            "{}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("action=/login"),
            "{}",
            outcome.reason
        );
    }

    #[test]
    fn tool_schema_refusal_keeps_schema_detail_and_does_not_blame_account_settings() {
        let outcome = TurnOutcome::classify(
            "opencode",
            "Upstream request failed: [invalid_request_error] tools.62.custom.input_schema: JSON schema is invalid. It must match JSON Schema draft 2020-12",
        );
        assert_eq!(outcome.kind, TurnOutcomeKind::ModelRefused);
        assert!(!outcome.retryable);
        assert!(
            outcome
                .reason
                .contains("tools.62.custom.input_schema: JSON schema is invalid"),
            "{}",
            outcome.reason
        );
        assert!(!outcome.reason.contains("[redacted]"), "{}", outcome.reason);
        let notice = outcome.notice();
        assert!(notice.contains("rejected a tool input schema"), "{notice}");
        assert!(
            !notice.contains("Check the provider account and model settings"),
            "{notice}"
        );

        let unrelated = TurnOutcome::classify(
            "opencode",
            "Upstream request failed while loading input_schema cache: temporary EOF",
        );
        assert_ne!(unrelated.kind, TurnOutcomeKind::ModelRefused);
    }

    #[test]
    fn row1150_raw_antigravity_api_status_errors_translate_to_plain_product_words() {
        let not_found = TurnOutcome::classify(
            "antigravity",
            "⚠ NOT_FOUND (code 404): Requested entity was not found",
        );
        assert_eq!(not_found.kind, TurnOutcomeKind::Other);
        assert!(!not_found.retryable);
        assert!(
            !not_found.reason.contains("NOT_FOUND")
                && !not_found.reason.contains("404")
                && !not_found.reason.contains("⚠")
                && !not_found.reason.contains("Requested entity"),
            "raw provider error leaked into TurnOutcome.reason: {}",
            not_found.reason
        );
        let notice = not_found.notice();
        assert!(
            notice.contains("could not find the requested model or account resource")
                && notice.contains("Check the provider account and model settings"),
            "unexpected notice: {notice}"
        );

        let denied = TurnOutcome::classify(
            "antigravity",
            "⚠ PERMISSION_DENIED (code 403): Caller does not have permission",
        );
        assert_eq!(denied.kind, TurnOutcomeKind::SignInRequired);
        assert!(!denied.reason.contains("PERMISSION_DENIED") && !denied.reason.contains("403"));

        let quota = TurnOutcome::classify(
            "antigravity",
            "⚠ RESOURCE_EXHAUSTED (code 429): Quota exceeded",
        );
        assert_eq!(quota.kind, TurnOutcomeKind::UsageLimit);
        assert!(!quota.reason.contains("RESOURCE_EXHAUSTED") && !quota.reason.contains("429"));
    }

    #[test]
    fn provider_failure_defaults_and_auth_or_root_notices_contain_no_internal_jargon() {
        let forbidden = [
            "kernel",
            "runtime events",
            "bounded recovery",
            "bounded restart",
            "refresh_token_invalidated",
            "provider_authentication_failed",
            "provider stream ended",
            "runtime unresponsive",
        ];
        for kind in [
            TurnOutcomeKind::InterruptedByRestart,
            TurnOutcomeKind::Overloaded,
            TurnOutcomeKind::UsageLimit,
            TurnOutcomeKind::SignInRequired,
            TurnOutcomeKind::ProviderCrashed,
            TurnOutcomeKind::Network,
            TurnOutcomeKind::ModelRefused,
            TurnOutcomeKind::StreamEnded,
            TurnOutcomeKind::Other,
        ] {
            let notice = TurnOutcome::provider_failure(kind, true).notice();
            let lower = notice.to_ascii_lowercase();
            for term in forbidden {
                assert!(
                    !lower.contains(term),
                    "provider_failure({kind:?}) leaked `{term}` in `{notice}`"
                );
            }
        }

        let auth_raw = super::super::classify_provider_terminal_failure_text(
            "codex",
            "HTTP 401 Unauthorized after refresh",
        )
        .expect("auth failure should classify");
        assert!(
            super::super::renewal_failure::oauth_renewal_evidence(&auth_raw),
            "internal renewal evidence must stay intact for recovery: `{auth_raw}`"
        );
        let auth_outcome = TurnOutcome::classify("codex", &auth_raw);
        assert_eq!(auth_outcome.kind, TurnOutcomeKind::SignInRequired);
        let auth_notice = auth_outcome.notice();
        for term in forbidden {
            assert!(
                !auth_notice.to_ascii_lowercase().contains(term),
                "auth notice leaked `{term}`: `{auth_notice}`"
            );
        }

        let root_raw = super::super::classify_provider_terminal_failure_text(
            "claude",
            "--dangerously-skip-permissions cannot be used with root/sudo privileges",
        )
        .expect("root refusal should classify");
        let root_outcome = TurnOutcome::classify("claude", &root_raw);
        let root_notice = root_outcome.notice();
        for term in forbidden {
            assert!(
                !root_notice.to_ascii_lowercase().contains(term),
                "root notice leaked `{term}`: `{root_notice}`"
            );
        }

        for (adapter, reason) in [
            (
                "claude",
                "Claude stopped responding, so this request was stopped.",
            ),
            (
                "antigravity",
                "Antigravity stopped responding, so this request was stopped.",
            ),
            (
                "opencode",
                "OpenCode stopped without sending a reply, so this request was stopped.",
            ),
            (
                "codex",
                "Codex stopped responding before finishing the reply.",
            ),
        ] {
            let outcome = TurnOutcome::classify(adapter, reason);
            assert_eq!(
                (outcome.kind, outcome.retryable),
                (TurnOutcomeKind::StreamEnded, true),
                "{adapter} plain-word stop must classify as retryable StreamEnded: {outcome:?}"
            );
            assert!(
                !outcome.notice().contains("Check the provider account"),
                "{adapter} plain-word stop must not blame account settings: `{}`",
                outcome.notice()
            );
        }
    }

    #[test]
    fn row1154_antigravity_resource_exhausted_quota_is_non_retryable_and_preserves_reset_time() {
        let now = 1_794_754_740_000_u64;
        let exhausted = TurnOutcome::classify(
            "antigravity",
            "⚠ RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h28m12s.",
        );
        assert_eq!(exhausted.kind, TurnOutcomeKind::UsageLimit);
        assert!(
            !exhausted.retryable,
            "exhausted quota must be non-retryable so usage_limit_stop & account refusal mark fire: {exhausted:?}"
        );
        assert!(
            !exhausted.reason.contains("RESOURCE_EXHAUSTED") && !exhausted.reason.contains("429"),
            "raw API status codes must not leak into user-facing reason: {}",
            exhausted.reason
        );
        assert_eq!(
            super::super::usage_limit_reset_at_ms(&exhausted.reason, now),
            Some(now + ((4 * 60 + 28) * 60 + 12) * 1_000),
            "reset duration must stay parseable from TurnOutcome.reason: {}",
            exhausted.reason
        );

        let transient = TurnOutcome::classify(
            "antigravity",
            "⚠ RESOURCE_EXHAUSTED (code 429): Too many requests per minute, please retry shortly",
        );
        assert_eq!(transient.kind, TurnOutcomeKind::UsageLimit);
        assert!(
            transient.retryable,
            "transient per-minute 429 must remain retryable: {transient:?}"
        );
    }

    #[test]
    fn row2784_took_too_long_start_timeout_classifies_as_retryable_network() {
        for (adapter, message) in [
            ("codex", "Codex took too long to start."),
            (
                "antigravity",
                "Antigravity took too long to answer while starting this turn.",
            ),
        ] {
            let outcome = TurnOutcome::classify(adapter, message);
            assert_eq!(
                (outcome.kind, outcome.retryable),
                (TurnOutcomeKind::Network, true),
                "{adapter} pre-start timeout must classify as retryable Network: {outcome:?}"
            );
        }
    }
}
