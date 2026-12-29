// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-enforced phone call policy owned by the person.
//!
//! Defaults: an inbound call rings for the person (only blocked numbers are declined) and nothing
//! is auto-answered.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

pub const POLICY_FILE_NAME: &str = "policy.json";
pub const DEFAULT_MAX_CALL_DURATION_SECS: u32 = 600;
pub const MIN_CALL_DURATION_SECS: u32 = 30;
pub const MAX_CALL_DURATION_SECS: u32 = 3600;
pub const MINUTES_PER_DAY: u16 = 24 * 60;

const MIN_E164_DIGITS: usize = 7;
const MAX_E164_DIGITS: usize = 15;

/// Normalizes a phone number into canonical E.164 (`+` followed by 7..=15 ASCII digits).
///
/// Strips ASCII spaces, dashes, and parentheses. Rejects empty input, control
/// characters, letters, missing leading `+`, or digit counts outside `7..=15`.
pub fn normalize_phone_number(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("phone number must not contain control characters".to_string());
    }

    let mut stripped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            ' ' | '-' | '(' | ')' => continue,
            other => stripped.push(other),
        }
    }

    if stripped.is_empty() {
        return Err("phone number must not be empty".to_string());
    }

    let Some(digits) = stripped.strip_prefix('+') else {
        return Err("phone number must start with `+` in E.164 format".to_string());
    };

    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(
            "phone number may only contain digits after `+` (plus spaces, dashes, or parentheses)"
                .to_string(),
        );
    }

    if !(MIN_E164_DIGITS..=MAX_E164_DIGITS).contains(&digits.len()) {
        return Err(format!(
            "phone number must contain between {MIN_E164_DIGITS} and {MAX_E164_DIGITS} digits"
        ));
    }

    Ok(format!("+{digits}"))
}

/// Validates and normalizes an optional ITU-T country calling code (1..=3 ASCII digits,
/// with or without a leading `+`, e.g. `"+44"` or `"44"` -> `"+44"`).
pub fn normalize_country_code(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("default_country_code must not contain control characters".to_string());
    }
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if digits.is_empty()
        || digits.len() > 3
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || digits.starts_with('0')
    {
        return Err(
            "default_country_code must be 1 to 3 ASCII digits starting with 1-9 (optional `+`)"
                .to_string(),
        );
    }
    Ok(format!("+{digits}"))
}

/// Normalizes an inbound caller ID reported by a modem/network into canonical E.164.
///
/// Modems and cellular networks commonly report caller IDs in E.164 (`+447700900456`),
/// international form without a leading `+` (`447700900456`), international `00`-prefixed
/// form (`00447700900456`), or national trunk-`0` form (`07700900456`, resolved via
/// `default_country_code` when configured).
pub fn normalize_caller_id(
    raw: &str,
    default_country_code: Option<&str>,
) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("phone number must not contain control characters".to_string());
    }

    let mut stripped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            ' ' | '-' | '(' | ')' => continue,
            other => stripped.push(other),
        }
    }

    if stripped.is_empty() {
        return Err("phone number must not be empty".to_string());
    }

    if stripped.starts_with('+') {
        return normalize_phone_number(&stripped);
    }

    if !stripped.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(
            "caller ID may only contain digits (with optional leading `+`, spaces, dashes, or parentheses)"
                .to_string(),
        );
    }

    if let Some(intl) = stripped.strip_prefix("00") {
        if intl.starts_with('0') {
            return Err("international caller ID after `00` must not start with `0`".to_string());
        }
        return normalize_phone_number(&format!("+{intl}"));
    }

    if let Some(national) = stripped.strip_prefix('0') {
        let Some(cc_raw) = default_country_code else {
            return Err(
                "national caller ID starting with `0` requires `default_country_code` in call policy"
                    .to_string(),
            );
        };
        let cc = normalize_country_code(cc_raw)?;
        return normalize_phone_number(&format!("{cc}{national}"));
    }

    normalize_phone_number(&format!("+{stripped}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboundCallMode {
    RejectAll,
    #[default]
    AskOwner,
    AutoAnswerAllowed,
}

/// Daily quiet-hours window in minutes since midnight (`0..1440`).
///
/// Supports midnight wrap-around when `start_minute > end_minute`
/// (for example `22:00` = `1320` to `07:00` = `420`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuietHours {
    pub start_minute: u16,
    pub end_minute: u16,
}

impl QuietHours {
    pub fn validate(&self) -> Result<(), String> {
        if self.start_minute >= MINUTES_PER_DAY {
            return Err(format!(
                "quiet hours start_minute must be less than {MINUTES_PER_DAY}"
            ));
        }
        if self.end_minute >= MINUTES_PER_DAY {
            return Err(format!(
                "quiet hours end_minute must be less than {MINUTES_PER_DAY}"
            ));
        }
        if self.start_minute == self.end_minute {
            return Err("quiet hours start_minute and end_minute must differ".to_string());
        }
        Ok(())
    }

    pub fn is_active(&self, minute_of_day: u16) -> bool {
        if self.start_minute >= MINUTES_PER_DAY
            || self.end_minute >= MINUTES_PER_DAY
            || self.start_minute == self.end_minute
        {
            return false;
        }
        let minute = minute_of_day % MINUTES_PER_DAY;
        if self.start_minute < self.end_minute {
            minute >= self.start_minute && minute < self.end_minute
        } else {
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallPolicy {
    pub inbound_mode: InboundCallMode,
    pub allowed_numbers: Vec<String>,
    pub blocked_numbers: Vec<String>,
    pub max_call_duration_secs: u32,
    pub quiet_hours: Option<QuietHours>,
    /// Optional home country calling code (e.g. `"+44"`) used to map national trunk-`0`
    /// caller IDs reported by modems to canonical E.164 when evaluating inbound rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_country_code: Option<String>,
    /// This phone's call agent (Phone settings): the only agent that answers and places calls; other agents ask it
    /// with a call request. The phone sets it up itself in a Room of its owner. Unset: Agent answers and call
    /// requests are refused ("Choose a call agent in Phone settings"); the person's own calls work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_agent: Option<CallAgentChoice>,
    /// Per-agent person-editable prompt additions keyed by `agent_id` (row 1281).
    /// When present for a bound agent, composed after the read-only Chariox default prompt.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_prompt_additions: BTreeMap<String, String>,
}

/// Designated call agent configured in Phone settings for one phone kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAgentChoice {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub account_id: Option<String>,
    /// Person-editable additions composed after the read-only Chariox default call-agent prompt (row 1281).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt_additions: Option<String>,
}

impl CallAgentChoice {
    /// Whether two choices select the same provider, model, and provider account (ignoring prompt additions).
    pub fn same_runtime_target(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self.model == other.model
            && self.account_id == other.account_id
    }

    pub fn validate_and_normalize(&self) -> Result<Self, String> {
        let provider = self.provider.trim().to_owned();
        let model = self.model.trim().to_owned();
        if provider.is_empty() || model.is_empty() {
            return Err("choose a provider and a model for the call agent".to_string());
        }
        let account_id = self
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let system_prompt_additions = super::call_prompt::validate_and_normalize_prompt_additions(
            self.system_prompt_additions.as_deref(),
        )?;
        Ok(Self {
            provider,
            model,
            account_id,
            system_prompt_additions,
        })
    }
}

/// The phone's own record of the agent it set up for the call agent; never on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAgentRef {
    pub session_id: String,
    pub agent_id: String,
}

/// Account exhaustion observed on a call-agent turn (row 1273), persisted beside `call_agent.json`
/// instead of arming a `UsageLimitStop` continuation that could redial a finished phone call hours
/// later, so a kernel restart does not report the exhausted account as ready again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAgentUsageLimit {
    pub provider: String,
    pub account_profile: String,
    pub stopped_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at_ms: Option<u64>,
}

impl Default for CallPolicy {
    fn default() -> Self {
        Self {
            inbound_mode: InboundCallMode::AskOwner,
            allowed_numbers: Vec::new(),
            blocked_numbers: Vec::new(),
            max_call_duration_secs: DEFAULT_MAX_CALL_DURATION_SECS,
            quiet_hours: None,
            default_country_code: None,
            call_agent: None,
            agent_prompt_additions: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum InboundDecision {
    AutoAnswer,
    AskOwner { reason: String },
    Decline { reason: String },
}

impl CallPolicy {
    /// Validates and canonicalizes all phone numbers and bounds in the policy.
    pub fn validate_and_normalize(&self) -> Result<Self, String> {
        if !(MIN_CALL_DURATION_SECS..=MAX_CALL_DURATION_SECS).contains(&self.max_call_duration_secs)
        {
            return Err(format!(
                "max_call_duration_secs must be between {MIN_CALL_DURATION_SECS} and {MAX_CALL_DURATION_SECS}"
            ));
        }

        if let Some(quiet_hours) = self.quiet_hours {
            quiet_hours.validate()?;
        }

        let default_country_code = self
            .default_country_code
            .as_deref()
            .map(normalize_country_code)
            .transpose()?;

        let mut agent_prompt_additions = BTreeMap::new();
        for (raw_agent_id, raw_additions) in &self.agent_prompt_additions {
            let agent_id = raw_agent_id.trim();
            if agent_id.is_empty() || agent_id.chars().any(char::is_control) {
                return Err(
                    "agent_prompt_additions keys must be non-empty agent ids without control characters"
                        .to_string(),
                );
            }
            if let Some(normalized) =
                super::call_prompt::validate_and_normalize_prompt_additions(Some(raw_additions))?
            {
                agent_prompt_additions.insert(agent_id.to_owned(), normalized);
            }
        }

        Ok(Self {
            inbound_mode: self.inbound_mode,
            allowed_numbers: normalize_number_list(&self.allowed_numbers, "allowed_numbers")?,
            blocked_numbers: normalize_number_list(&self.blocked_numbers, "blocked_numbers")?,
            max_call_duration_secs: self.max_call_duration_secs,
            quiet_hours: self.quiet_hours,
            default_country_code,
            call_agent: self
                .call_agent
                .as_ref()
                .map(CallAgentChoice::validate_and_normalize)
                .transpose()?,
            agent_prompt_additions,
        })
    }

    /// Resolves person-editable prompt additions for `agent_id`: explicit per-agent entry first,
    /// falling back to the configured `call_agent.system_prompt_additions`.
    pub fn prompt_additions_for_agent(&self, agent_id: &str) -> Option<&str> {
        self.agent_prompt_additions
            .get(agent_id)
            .map(String::as_str)
            .or_else(|| {
                self.call_agent
                    .as_ref()
                    .and_then(|choice| choice.system_prompt_additions.as_deref())
            })
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }

    pub fn evaluate_inbound(&self, raw_number: &str, minute_of_day: u16) -> InboundDecision {
        let normalized = normalize_caller_id(raw_number, self.default_country_code.as_deref());
        let number = match normalized {
            Ok(number) => number,
            Err(error) => {
                if matches!(self.inbound_mode, InboundCallMode::AskOwner) {
                    return InboundDecision::AskOwner {
                        reason: "inbound call from withheld or unparsed caller id requires owner approval".to_string(),
                    };
                }
                return InboundDecision::Decline {
                    reason: format!("invalid caller number: {error}"),
                };
            }
        };

        if list_contains_number(&self.blocked_numbers, &number) {
            return InboundDecision::Decline {
                reason: format!("caller {number} is blocked by call policy"),
            };
        }

        match self.inbound_mode {
            InboundCallMode::RejectAll => InboundDecision::Decline {
                reason: "inbound calls are rejected by call policy".to_string(),
            },
            InboundCallMode::AskOwner => InboundDecision::AskOwner {
                reason: format!("inbound call from {number} requires owner approval"),
            },
            InboundCallMode::AutoAnswerAllowed => {
                if !list_contains_number(&self.allowed_numbers, &number) {
                    return InboundDecision::Decline {
                        reason: format!("caller {number} is not on the inbound allowlist"),
                    };
                }
                if self
                    .quiet_hours
                    .is_some_and(|window| window.is_active(minute_of_day))
                {
                    return InboundDecision::AskOwner {
                        reason: format!(
                            "quiet hours are active; owner approval is required for {number}"
                        ),
                    };
                }
                InboundDecision::AutoAnswer
            }
        }
    }
}

pub fn policy_path(dir: &Path) -> PathBuf {
    dir.join(POLICY_FILE_NAME)
}

pub fn load_policy(dir: &Path) -> Result<CallPolicy, DaemonError> {
    let path = policy_path(dir);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallPolicy::default());
        }
        Err(error) => {
            return Err(super::call_prompt::refuse(
                "calls_policy_read_failed",
                format!(
                    "Cannot read call policy at {}: {error}. Check file permissions and try again.",
                    path.display()
                ),
                true,
            ));
        }
    };
    let parsed: CallPolicy = serde_json::from_slice(&bytes).map_err(|error| {
        super::call_prompt::refuse(
            "calls_policy_invalid",
            format!(
                "Stored call policy at {} is invalid JSON: {error}. Fix or replace the call policy.",
                path.display()
            ),
            false,
        )
    })?;
    parsed.validate_and_normalize().map_err(|error| {
        super::call_prompt::refuse(
            "calls_policy_invalid",
            format!("Stored call policy is invalid: {error}."),
            false,
        )
    })
}

pub fn save_policy(dir: &Path, policy: &CallPolicy) -> Result<CallPolicy, DaemonError> {
    let normalized = policy.validate_and_normalize().map_err(|error| {
        super::call_prompt::refuse(
            "calls_policy_invalid",
            format!("Invalid call policy: {error}."),
            false,
        )
    })?;
    let bytes = serde_json::to_vec_pretty(&normalized).map_err(|error| {
        super::call_prompt::refuse(
            "calls_policy_encode_failed",
            format!("Cannot encode call policy: {error}."),
            false,
        )
    })?;
    let path = policy_path(dir);
    std::fs::create_dir_all(dir)
        .and_then(|()| crate::config::write_private_file(&path, &bytes))
        .map_err(|error| {
            super::call_prompt::refuse(
                "calls_policy_write_failed",
                format!(
                    "Cannot save call policy to {}: {error}. Check disk space and permissions, then try again.",
                    path.display()
                ),
                true,
            )
        })?;
    Ok(normalized)
}

const CALL_AGENT_FILE_NAME: &str = "call_agent.json";

/// The agent the phone set up for its call agent; none when there is none or the record cannot be read (the phone
/// then shows the call agent as not set up, and the next choice in Phone settings sets it up again).
pub fn load_call_agent_ref(dir: &Path) -> Option<CallAgentRef> {
    let path = dir.join(CALL_AGENT_FILE_NAME);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            crate::logging::warn_with_fields(
                "calls.policy",
                "the call agent record could not be read",
                serde_json::json!({ "path": path.display().to_string(), "error": error.to_string() }),
            );
            return None;
        }
    };
    serde_json::from_slice(&bytes)
        .map_err(|error| {
            crate::logging::warn_with_fields(
                "calls.policy",
                "the call agent record is not valid",
                serde_json::json!({ "path": path.display().to_string(), "error": error.to_string() }),
            )
        })
        .ok()
}

pub fn save_call_agent_ref(dir: &Path, bound: Option<&CallAgentRef>) -> Result<(), DaemonError> {
    let path = dir.join(CALL_AGENT_FILE_NAME);
    let written = match bound {
        None => match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
        Some(bound) => {
            let bytes = serde_json::to_vec_pretty(bound).map_err(|error| {
                super::call_prompt::refuse(
                    "calls_policy_encode_failed",
                    format!("Cannot encode the call agent record: {error}."),
                    false,
                )
            })?;
            std::fs::create_dir_all(dir)
                .and_then(|()| crate::config::write_private_file(&path, &bytes))
        }
    };
    written.map_err(|error| {
        super::call_prompt::refuse(
            "calls_policy_write_failed",
            format!(
                "Cannot save the call agent record to {}: {error}. Check disk space and permissions, then try again.",
                path.display()
            ),
            true,
        )
    })
}

const CALL_AGENT_USAGE_LIMIT_FILE_NAME: &str = "call_agent_usage_limit.json";

/// Saved account usage limit for the call agent, if present, valid, with a named `reset_at_ms`
/// still in the future. Expired or unnamed-end records are removed on load so restarts never trap
/// an account without a known reset time.
pub fn load_call_agent_usage_limit(dir: &Path, now_ms: u64) -> Option<CallAgentUsageLimit> {
    let path = dir.join(CALL_AGENT_USAGE_LIMIT_FILE_NAME);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            crate::logging::warn_with_fields(
                "calls.policy",
                "the call agent usage limit record could not be read",
                serde_json::json!({ "path": path.display().to_string(), "error": error.to_string() }),
            );
            return None;
        }
    };
    let limit: CallAgentUsageLimit = match serde_json::from_slice(&bytes) {
        Ok(limit) => limit,
        Err(error) => {
            crate::logging::warn_with_fields(
                "calls.policy",
                "the call agent usage limit record is not valid",
                serde_json::json!({ "path": path.display().to_string(), "error": error.to_string() }),
            );
            return None;
        }
    };
    if limit.provider.trim().is_empty() || limit.account_profile.trim().is_empty() {
        return None;
    }
    let Some(reset_at_ms) = limit.reset_at_ms else {
        let _ = std::fs::remove_file(&path);
        return None;
    };
    if reset_at_ms <= now_ms {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(limit)
}

pub fn save_call_agent_usage_limit(
    dir: &Path,
    limit: Option<&CallAgentUsageLimit>,
) -> Result<(), DaemonError> {
    let path = dir.join(CALL_AGENT_USAGE_LIMIT_FILE_NAME);
    let persisted = limit.filter(|limit| limit.reset_at_ms.is_some());
    let written = match persisted {
        None => match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
        Some(limit) => {
            let bytes = serde_json::to_vec_pretty(limit).map_err(|error| {
                super::call_prompt::refuse(
                    "calls_policy_encode_failed",
                    format!("Cannot encode the call agent usage limit record: {error}."),
                    false,
                )
            })?;
            std::fs::create_dir_all(dir)
                .and_then(|()| crate::config::write_private_file(&path, &bytes))
        }
    };
    written.map_err(|error| {
        super::call_prompt::refuse(
            "calls_policy_write_failed",
            format!(
                "Cannot save the call agent usage limit record to {}: {error}. Check disk space and permissions, then try again.",
                path.display()
            ),
            true,
        )
    })
}

fn normalize_number_list(numbers: &[String], field: &str) -> Result<Vec<String>, String> {
    let mut normalized = BTreeSet::new();
    for raw in numbers {
        let canonical = normalize_phone_number(raw)
            .map_err(|error| format!("{field} entry `{raw}` is invalid: {error}"))?;
        normalized.insert(canonical);
    }
    Ok(normalized.into_iter().collect())
}

fn list_contains_number(entries: &[String], normalized_target: &str) -> bool {
    entries.iter().any(|entry| {
        entry == normalized_target
            || normalize_phone_number(entry).as_deref() == Ok(normalized_target)
    })
}
