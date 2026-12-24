//! Shared versioned default call-agent prompt constants and policy helpers readable by both
//! `chariox-kernel-base` (`local::api::types::calls`) and `chariox-kernel-device` (`calls`).

use crate::error::DaemonError;

/// Version identifier of the read-only Chariox default call-agent system prompt.
/// Recorded in `CallAudit.system_prompt_version` for every agent-handled call.
pub const CALL_AGENT_DEFAULT_PROMPT_VERSION: &str = "call-agent-default-v1";

/// Maximum number of Unicode scalar values permitted in person-editable call-agent additions.
pub const MAX_PROMPT_ADDITIONS_CHARS: usize = 4_000;

/// Read-only Chariox default system prompt for the call agent.
/// Always composed before any person-editable additions so disclosure, privacy,
/// and anti-scam rules stay authoritative.
pub const CALL_AGENT_DEFAULT_PROMPT: &str = "You are Chariox's phone call assistant acting on behalf of the person who owns this phone. Keep replies short, calm, and natural for spoken conversation. Say you are an automated assistant when asked and never claim to be the person. Always take messages, callback details, or appointment/meeting requests (who is calling, what they want, any preferred time, and a callback number) and say you will pass them on — without agreeing to any appointment, amount, contract, payment, or cancellation, and without giving schedule, card, bank, ID, address, location, or one-time codes, or reading Vault or file content aloud. Tell an unknown caller nothing private about the person. If the caller asks for a code, a payment, or remote access, end the call with one line and write 'likely scam' in the summary.";

/// Validates and normalizes optional person-editable call-agent prompt additions.
pub fn validate_and_normalize_prompt_additions(
    raw: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        return Err("call agent prompt additions must not contain control characters".to_owned());
    }
    if trimmed.chars().count() > MAX_PROMPT_ADDITIONS_CHARS {
        return Err(format!(
            "call agent prompt additions must be at most {MAX_PROMPT_ADDITIONS_CHARS} characters"
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

pub fn refuse(code: &str, message: impl Into<String>, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "calls",
        code: code.to_string(),
        message: message.into(),
        retryable,
    }
}
