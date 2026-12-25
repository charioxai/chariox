//! Provider-facing errors start with guidance. Transport details stay in the kernel log.
use crate::error::DaemonError;
pub(crate) fn message(error: &DaemonError) -> String {
    match error {
        DaemonError::UserDomainRefused { reason } => {
            crate::logging::warn_with_fields(
                "daemon.runtime_mcp",
                "runtime MCP request refused",
                serde_json::json!({
                    "reason": reason.code(),
                }),
            );
            format!("{}: User-domain request refused", reason.code())
        }
        DaemonError::WorkflowCodeCpuLimitExceeded { cpu_limit_seconds } => {
            format!("{error} (CPU cap: RLIMIT_CPU limit {cpu_limit_seconds}s)")
        }
        DaemonError::LocalTransport { operation, message } => {
            log_transport_failure(operation, None, message);
            message.clone()
        }
        DaemonError::RelayTransport {
            operation,
            code,
            message,
            retryable,
        } => {
            log_transport_failure(operation, Some((code.as_str(), *retryable)), message);
            message.clone()
        }
        _ => error.to_string(),
    }
}

pub(crate) fn bounded_log_reason(message: &str) -> String {
    const LIMIT: usize = 512;
    let redacted = crate::secret_redaction::redact_secrets(message);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in collapsed.chars() {
        if out.len() + ch.len_utf8() > LIMIT {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "unknown error".to_string()
    } else {
        out
    }
}

fn log_transport_failure(operation: &str, relay: Option<(&str, bool)>, reason: &str) {
    crate::logging::warn_with_fields(
        "daemon.runtime_mcp",
        "runtime MCP request failed",
        serde_json::json!({
            "operation": operation,
            "relay_code": relay.map(|(code, _)| code),
            "retryable": relay.map(|(_, retryable)| retryable),
            "reason": bounded_log_reason(reason),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mp11_mcp_policy_refusal_retains_its_public_code() {
        let error = DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        };
        assert_eq!(
            message(&error),
            "user_domain_not_granted: User-domain request refused"
        );
    }

    /// A refusal that crossed the relay from the kernel that holds the room still
    /// reads as the sentence that kernel wrote.
    #[test]
    fn mp11_forwarded_room_refusal_reaches_the_provider_as_its_sentence() {
        use crate::runtime::room_tool_admission::{REFUSED_CODE, RETRY_CODE};
        let sentence = "agent is unavailable in this room";
        for (code, retryable) in [(REFUSED_CODE, false), (RETRY_CODE, true)] {
            let forwarded = DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: code.to_owned(),
                message: sentence.to_owned(),
                retryable,
            };
            assert_eq!(message(&forwarded), sentence);
        }
    }

    #[test]
    fn room_command_refusal_starts_with_its_guidance() {
        let guidance = "Unknown room command. Use chariox.commands.list to see available commands.";
        let error = DaemonError::LocalTransport {
            operation: "runtime_tool_meta.run_command",
            message: guidance.into(),
        };
        assert_eq!(message(&error), guidance);
    }

    const STALE_ELEMENT: &str =
        "browser controller `browser.action` failed with stale_element_reference: the element is stale";

    #[test]
    fn controller_refusal_reaches_the_agent_as_one_bare_sentence() {
        let received = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "browser_controller_failed".to_string(),
            message: STALE_ELEMENT.to_string(),
            retryable: false,
        };
        assert_eq!(message(&received), STALE_ELEMENT);
        let local = DaemonError::LocalTransport {
            operation: "browser_controller.route",
            message: STALE_ELEMENT.to_string(),
        };
        assert_eq!(message(&local), STALE_ELEMENT);
        let wrapped = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "transport_error".to_string(),
            message: STALE_ELEMENT.to_string(),
            retryable: true,
        };
        assert_eq!(message(&wrapped), STALE_ELEMENT);
    }

    #[test]
    fn row_2273_bounded_log_reason_preserves_failure_reason_and_bounds_length() {
        assert_eq!(
            bounded_log_reason("  browser   CDP method\nPage.captureScreenshot timed out  "),
            "browser CDP method Page.captureScreenshot timed out"
        );
        assert_eq!(bounded_log_reason("   "), "unknown error");
        let long = "x".repeat(600);
        let trimmed = bounded_log_reason(&long);
        assert!(trimmed.ends_with('…'));
        assert!(trimmed.len() <= 515);
        let secret = bounded_log_reason("failed auth sk-ant-api03-generated-test-only-secret");
        assert!(secret.contains("failed auth"), "{secret}");
        assert!(
            !secret.contains("sk-ant-api03-generated-test-only-secret"),
            "{secret}"
        );
    }
}
