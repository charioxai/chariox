// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-10/MP-11: keep kernel dispatch diagnostics out of agent transcripts.

use crate::error::DaemonError;

pub fn is_internal_dispatch_diagnostic(message: &str) -> bool {
    [
        "Provider prompt dispatch failed: ",
        "Prompt dispatch failed after acknowledgement: ",
        "Request not carried out: ",
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix))
}

pub fn user_facing_dispatch_failure(error: &DaemonError) -> String {
    let message = match error {
        DaemonError::ProviderProtocol { operation, .. } => operation_failure_summary(operation),
        DaemonError::ProviderRefusal { message } => {
            return crate::provider::TurnOutcome::classify("", message).notice();
        }
        DaemonError::LocalTransport { message, .. } => {
            return crate::provider::sanitize_provider_diagnostic(message);
        }
        _ => "The provider could not complete the request.",
    };
    message.to_string()
}

/// The provider's own failure when it refused the dispatch. A kernel-side
/// error carries none and stays an internal diagnostic.
pub fn provider_dispatch_failure(
    adapter_key: &str,
    error: &DaemonError,
) -> Option<crate::provider::TurnOutcome> {
    match error {
        DaemonError::ProviderRefusal { message } => {
            let redacted = crate::secret_redaction::redact_secrets(message);
            Some(crate::provider::TurnOutcome::classify(
                adapter_key,
                &redacted,
            ))
        }
        DaemonError::ProviderProtocol { .. }
            if crate::provider::is_unresponsive_provider_error(error) =>
        {
            Some(crate::provider::TurnOutcome::provider_unresponsive(
                adapter_key,
            ))
        }
        _ => None,
    }
}

/// Plain-word notice shown to a Room's owner when prompt dispatch fails.
/// Uses the classified provider outcome's own notice when present, or plain
/// words for a kernel/protocol failure — never raw inner error text.
pub fn dispatch_failure_owner_notice(
    failure: Option<&crate::provider::TurnOutcome>,
    error: &DaemonError,
) -> String {
    if let Some(outcome) = failure {
        let notice = outcome.notice();
        if !notice.trim().is_empty() {
            return notice;
        }
    }
    match error {
        DaemonError::ProviderProtocol { operation, .. } => format!(
            "The message did not reach the agent. {}",
            operation_failure_summary(operation)
        ),
        DaemonError::ProviderRefusal { message } => {
            let redacted = crate::secret_redaction::redact_secrets(message);
            crate::provider::TurnOutcome::classify("", &redacted).notice()
        }
        _ => "The message did not reach the agent. Send it again to retry.".to_string(),
    }
}

fn operation_failure_summary(operation: &str) -> &'static str {
    match operation {
        "session_permissions" => "The provider could not confirm session permissions.",
        "provider_catalog" | "provider_configuration" => {
            "The provider's model list is unavailable."
        }
        "configuration_read" => "The provider's configuration is unavailable.",
        "agent_catalog" => "The provider's agent list is unavailable.",
        "mcp_status" | "mcp_registration" | "mcp_connect" | "opencode_mcp_ready" => {
            "The provider's Chariox tool connection is unavailable."
        }
        "codex_endpoint_unhealthy" => "Codex took too long to start.",
        "codex_utility_timeout" => "Codex took too long to answer.",
        "antigravity_utility_timeout" => "Antigravity took too long to answer.",
        _ => "The provider could not confirm the request.",
    }
}

/// Public projection of older durable failures; retain private ledger diagnostics.
pub fn public_task_failure_reason(reason: &str) -> String {
    let lower = reason.to_ascii_lowercase();
    if ["retained obligations", "attributed result", "condition_met"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return "Waiting for the result.".into();
    }
    if lower.contains("retained instructions") {
        return "This agent needs your help to continue.".into();
    }
    if lower.contains("repeated invalid turn end") {
        return "Its turn ended before its work was done. Resume to continue, or Cancel.".into();
    }
    if lower.contains("agent_lifecycle_quarantine") || lower.contains("is quarantined") {
        return "This agent's saved work state could not be read safely and cannot be resumed. Cancel this work or stop the agent to clear it.".into();
    }
    if reason.contains("Provider prompt dispatch failed: provider protocol `") {
        if let Some((_, operation)) = reason.split_once("provider protocol `") {
            if let Some((operation, _)) = operation.split_once('`') {
                return format!(
                    "{} Check the result before using Resume to retry, or Cancel.",
                    operation_failure_summary(operation)
                );
            }
        }
    }
    reason.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_failure_and_blocked_cards_read_in_plain_words() {
        {
            // Owner task failure uses plain waiting words.
            assert_eq!(
                public_task_failure_reason(
                    "Waiting for an attributed result and condition_met receipt; retained obligations"
                ),
                "Waiting for the result."
            );
        }
        {
            // Live (orch10-cards, PCD-01 F5): after a restart the person's card read "agent-1: Repeated
            // invalid turn end; owner must resume or cancel". A blocked task's card says in plain words
            // what happened and what Resume and Cancel do.
            // A blocked task card reads in plain words.
            assert_eq!(
                public_task_failure_reason(
                    "Repeated invalid turn end; owner must resume or cancel"
                ),
                "Its turn ended before its work was done. Resume to continue, or Cancel."
            );
        }
    }

    #[test]
    fn ea2_75_refused_dispatch_errors_use_the_same_calm_recovery_text() {
        let error = DaemonError::ProviderRefusal {
            message: "Codex error [server_overloaded]: Selected model is at capacity. Please try a different model.".into(),
        };
        assert_eq!(
            user_facing_dispatch_failure(&error),
            "Selected model is at capacity. Please try a different model. Try again in a moment or choose another model."
        );
    }

    #[test]
    fn older_durable_dispatch_reason_has_no_internal_protocol_text() {
        let reason = public_task_failure_reason("The provider could not confirm the request: Provider prompt dispatch failed: provider protocol `session_permissions` failed for run `private-run`: read failed. Check the result before using Resume to retry, or Cancel.");
        assert!(reason.contains("session permissions"));
        assert!(reason.contains("Resume"));
        assert!(!reason.contains("private-run"));
        assert!(!reason.contains("provider protocol"));
        assert_eq!(
            public_task_failure_reason("Owner must restore the service"),
            "Owner must restore the service"
        );
    }

    #[test]
    fn internal_dispatch_diagnostic_has_a_plain_owner_cause() {
        let reason = user_facing_dispatch_failure(&DaemonError::ProviderProtocol {
            provider_run_id: "private-run-id".into(),
            operation: "session_permissions",
            message: "Resource temporarily unavailable (os error 11)".into(),
        });
        assert!(reason.contains("session permissions"));
        assert!(!reason.contains("private-run-id"));
        assert!(!reason.contains("session_permissions"));
        assert!(!reason.contains("provider protocol"));
        assert!(is_internal_dispatch_diagnostic(
            "Provider prompt dispatch failed: detail"
        ));
        assert!(!is_internal_dispatch_diagnostic("The agent's own answer"));
    }

    #[test]
    fn dispatch_failure_owner_notice_hides_raw_kernel_and_provider_prefixes() {
        let refusal = DaemonError::ProviderRefusal {
            message:
                "Codex error [server_overloaded]: Selected model is at capacity. Please try a different model."
                    .into(),
        };
        let outcome = provider_dispatch_failure("codex", &refusal);
        let refusal_notice = dispatch_failure_owner_notice(outcome.as_ref(), &refusal);
        assert_eq!(refusal_notice, outcome.unwrap().notice());
        assert!(!refusal_notice.contains("Codex error [server_overloaded]"));

        let transport = DaemonError::LocalTransport {
            operation: "submit Claude headless prompt",
            message: "provider run actor queue rejected command for `run-1`: queue is full".into(),
        };
        let transport_notice = dispatch_failure_owner_notice(None, &transport);
        assert_eq!(
            transport_notice,
            "The message did not reach the agent. Send it again to retry."
        );
        assert!(!transport_notice.contains("run-1"));
        assert!(!transport_notice.contains("queue is full"));

        let protocol = DaemonError::ProviderProtocol {
            provider_run_id: "private-run-id".into(),
            operation: "session_permissions",
            message: "Resource temporarily unavailable (os error 11)".into(),
        };
        let protocol_notice = dispatch_failure_owner_notice(None, &protocol);
        assert!(protocol_notice.contains("session permissions"));
        assert!(!protocol_notice.contains("private-run-id"));
        assert!(!protocol_notice.contains("os error 11"));
    }

    #[test]
    fn row2986_quarantined_task_reason_reads_in_plain_words_and_names_cancel() {
        let raw = "This agent's state row agent_tasks/prompt-1 is quarantined in agent_lifecycle_quarantine. Restore authoritative state or cancel the agent's work. Obligation coverage is unknown";
        let public = public_task_failure_reason(raw);
        assert!(
            !public.contains("agent_tasks")
                && !public.contains("agent_lifecycle_quarantine")
                && !public.contains("quarantined"),
            "internal quarantine terms must not leak to user views: {public}"
        );
        assert!(
            public.contains("Cancel") || public.contains("stop"),
            "plain reason must name the recovery action: {public}"
        );
    }

    #[test]
    fn row2784_codex_and_antigravity_timeout_operations_use_plain_words() {
        for (operation, expected) in [
            ("codex_endpoint_unhealthy", "Codex took too long to start."),
            ("codex_utility_timeout", "Codex took too long to answer."),
            (
                "antigravity_utility_timeout",
                "Antigravity took too long to answer.",
            ),
        ] {
            let shown = user_facing_dispatch_failure(&DaemonError::ProviderProtocol {
                provider_run_id: "private-run".into(),
                operation,
                message: "internal detail".into(),
            });
            assert_eq!(shown, expected);
        }
    }
}
