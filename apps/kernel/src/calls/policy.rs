//! Kernel-enforced phone call policy owned by the person.
//!
//! Defaults are fail-safe: inbound calls are rejected and outbound calls
//! require explicit owner confirmation until the person configures rules.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;
use crate::voice_capabilities::{voice_provider_descriptor, VoiceCapability, VOICE_PROVIDERS};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboundCallMode {
    #[default]
    RejectAll,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallVoiceEngineMode {
    /// Use full-duplex voice when a matching configured duplex provider is available,
    /// falling back to local cascade (STT -> agent -> TTS) otherwise.
    #[default]
    Auto,
    /// Require full-duplex realtime voice; fail with an actionable reason if unavailable.
    Duplex,
    /// Always use the cascade loop (STT -> agent -> TTS).
    Cascade,
}

fn default_true() -> bool {
    true
}

/// Designated call agent configured in Phone settings for one phone kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallAgentSpec {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default)]
    pub voice_engine: CallVoiceEngineMode,
    /// Optional explicit duplex voice provider id (e.g. `openai` or `gemini`).
    /// When `None`, derived from `provider` through the kernel's `VOICE_PROVIDERS` table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplex_provider: Option<String>,
    /// Optional voice preset name for the duplex model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// Restrict full-duplex voice to a provider matching `CallAgentSpec::provider`.
    #[serde(default = "default_true")]
    pub require_matching_agent_provider: bool,
}

impl CallAgentSpec {
    pub fn validate_and_normalize(&self) -> Result<Self, String> {
        let provider = self.provider.trim().to_ascii_lowercase();
        if provider.is_empty() {
            return Err("call_agent.provider must not be empty".to_string());
        }
        let model = self.model.trim().to_string();
        if model.is_empty() {
            return Err("call_agent.model must not be empty".to_string());
        }
        let account_id = self
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let duplex_provider = self
            .duplex_provider
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_ascii_lowercase());
        if let Some(ref duplex_id) = duplex_provider {
            let Some(descriptor) = voice_provider_descriptor(duplex_id) else {
                return Err(format!(
                    "call_agent.duplex_provider `{duplex_id}` is not a registered voice provider"
                ));
            };
            if !descriptor.supports(VoiceCapability::Duplex) {
                return Err(format!(
                    "call_agent.duplex_provider `{duplex_id}` does not support full-duplex voice"
                ));
            }
        }
        let voice = self
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        Ok(Self {
            provider,
            model,
            account_id,
            voice_engine: self.voice_engine,
            duplex_provider,
            voice,
            require_matching_agent_provider: self.require_matching_agent_provider,
        })
    }
}

/// Resolved voice engine selected for an agent-handled phone call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ResolvedCallVoiceEngine {
    Duplex {
        provider_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        voice: Option<String>,
    },
    Cascade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback_reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CallPolicy {
    pub inbound_mode: InboundCallMode,
    pub allowed_numbers: Vec<String>,
    pub blocked_numbers: Vec<String>,
    pub outbound_requires_confirmation: bool,
    pub outbound_allowed_numbers: Vec<String>,
    pub max_call_duration_secs: u32,
    pub quiet_hours: Option<QuietHours>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_agent: Option<CallAgentSpec>,
}

impl Default for CallPolicy {
    fn default() -> Self {
        Self {
            inbound_mode: InboundCallMode::RejectAll,
            allowed_numbers: Vec::new(),
            blocked_numbers: Vec::new(),
            outbound_requires_confirmation: true,
            outbound_allowed_numbers: Vec::new(),
            max_call_duration_secs: DEFAULT_MAX_CALL_DURATION_SECS,
            quiet_hours: None,
            call_agent: None,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum OutboundDecision {
    Allow,
    RequireOwnerConfirmation { number: String },
    Deny { reason: String },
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

        let call_agent = self
            .call_agent
            .as_ref()
            .map(CallAgentSpec::validate_and_normalize)
            .transpose()?;

        Ok(Self {
            inbound_mode: self.inbound_mode,
            allowed_numbers: normalize_number_list(&self.allowed_numbers, "allowed_numbers")?,
            blocked_numbers: normalize_number_list(&self.blocked_numbers, "blocked_numbers")?,
            outbound_requires_confirmation: self.outbound_requires_confirmation,
            outbound_allowed_numbers: normalize_number_list(
                &self.outbound_allowed_numbers,
                "outbound_allowed_numbers",
            )?,
            max_call_duration_secs: self.max_call_duration_secs,
            quiet_hours: self.quiet_hours,
            call_agent,
        })
    }

    /// Resolves whether the designated call agent should run with full-duplex live voice
    /// or fall back to cascade, enforcing the matching-agent-provider policy when enabled.
    pub fn resolve_call_voice_engine(
        &self,
        configured_duplex_providers: &[&str],
    ) -> Result<ResolvedCallVoiceEngine, DaemonError> {
        let Some(agent) = self.call_agent.as_ref() else {
            return Err(super::refuse(
                "calls_no_call_agent",
                "Choose a call agent in Phone settings before answering or placing an agent call.",
                false,
            ));
        };
        let agent = agent
            .validate_and_normalize()
            .map_err(|reason| super::refuse("calls_policy_invalid", reason, false))?;

        if agent.voice_engine == CallVoiceEngineMode::Cascade {
            return Ok(ResolvedCallVoiceEngine::Cascade {
                fallback_reason: None,
            });
        }

        let matched_by_agent = VOICE_PROVIDERS.iter().find(|descriptor| {
            descriptor.supports(VoiceCapability::Duplex)
                && descriptor.agent_provider_id == Some(agent.provider.as_str())
        });

        let candidate = match agent.duplex_provider.as_deref() {
            Some(explicit_id) => {
                let descriptor = voice_provider_descriptor(explicit_id).ok_or_else(|| {
                    super::refuse(
                        "voice_duplex_provider_unsupported",
                        format!("Voice provider `{explicit_id}` is not registered."),
                        false,
                    )
                })?;
                if agent.require_matching_agent_provider
                    && descriptor.agent_provider_id != Some(agent.provider.as_str())
                {
                    let reason = format!(
                        "Full-duplex voice provider `{explicit_id}` requires a matching call agent type (current call agent is `{}`).",
                        agent.provider
                    );
                    return match agent.voice_engine {
                        CallVoiceEngineMode::Auto => Ok(ResolvedCallVoiceEngine::Cascade {
                            fallback_reason: Some(reason),
                        }),
                        CallVoiceEngineMode::Duplex => {
                            Err(super::refuse("calls_duplex_agent_mismatch", reason, false))
                        }
                        CallVoiceEngineMode::Cascade => unreachable!(),
                    };
                }
                Some(descriptor)
            }
            None => matched_by_agent,
        };

        let Some(descriptor) = candidate else {
            let reason = format!(
                "Call agent provider `{}` has no matching full-duplex voice provider configured.",
                agent.provider
            );
            return match agent.voice_engine {
                CallVoiceEngineMode::Auto => Ok(ResolvedCallVoiceEngine::Cascade {
                    fallback_reason: Some(reason),
                }),
                CallVoiceEngineMode::Duplex => {
                    Err(super::refuse("calls_duplex_agent_mismatch", reason, false))
                }
                CallVoiceEngineMode::Cascade => unreachable!(),
            };
        };

        if !configured_duplex_providers.contains(&descriptor.id) {
            let reason = format!(
                "Add a {} voice API key in Settings -> Voice to enable full-duplex calls.",
                descriptor.display_name
            );
            return match agent.voice_engine {
                CallVoiceEngineMode::Auto => Ok(ResolvedCallVoiceEngine::Cascade {
                    fallback_reason: Some(reason),
                }),
                CallVoiceEngineMode::Duplex => Err(super::refuse("voice_no_key", reason, false)),
                CallVoiceEngineMode::Cascade => unreachable!(),
            };
        }

        Ok(ResolvedCallVoiceEngine::Duplex {
            provider_id: descriptor.id.to_owned(),
            voice: agent.voice,
        })
    }

    pub fn evaluate_inbound(&self, raw_number: &str, minute_of_day: u16) -> InboundDecision {
        let normalized = normalize_phone_number(raw_number);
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

    pub fn evaluate_outbound(&self, raw_number: &str) -> OutboundDecision {
        let number = match normalize_phone_number(raw_number) {
            Ok(number) => number,
            Err(error) => {
                return OutboundDecision::Deny {
                    reason: format!("invalid destination number: {error}"),
                };
            }
        };

        if list_contains_number(&self.blocked_numbers, &number) {
            return OutboundDecision::Deny {
                reason: format!("destination {number} is blocked by call policy"),
            };
        }

        let in_outbound_allowlist = list_contains_number(&self.outbound_allowed_numbers, &number);

        if self.outbound_requires_confirmation {
            if in_outbound_allowlist {
                OutboundDecision::Allow
            } else {
                OutboundDecision::RequireOwnerConfirmation { number }
            }
        } else if self.outbound_allowed_numbers.is_empty() || in_outbound_allowlist {
            OutboundDecision::Allow
        } else {
            OutboundDecision::Deny {
                reason: format!("destination {number} is not on the outbound allowlist"),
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
            return Err(super::refuse(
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
        super::refuse(
            "calls_policy_invalid",
            format!(
                "Stored call policy at {} is invalid JSON: {error}. Fix or replace the call policy.",
                path.display()
            ),
            false,
        )
    })?;
    parsed.validate_and_normalize().map_err(|error| {
        super::refuse(
            "calls_policy_invalid",
            format!("Stored call policy is invalid: {error}."),
            false,
        )
    })
}

pub fn save_policy(dir: &Path, policy: &CallPolicy) -> Result<CallPolicy, DaemonError> {
    let normalized = policy.validate_and_normalize().map_err(|error| {
        super::refuse(
            "calls_policy_invalid",
            format!("Invalid call policy: {error}."),
            false,
        )
    })?;
    let bytes = serde_json::to_vec_pretty(&normalized).map_err(|error| {
        super::refuse(
            "calls_policy_encode_failed",
            format!("Cannot encode call policy: {error}."),
            false,
        )
    })?;
    let path = policy_path(dir);
    std::fs::create_dir_all(dir)
        .and_then(|()| crate::config::write_private_file(&path, &bytes))
        .map_err(|error| {
            super::refuse(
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
