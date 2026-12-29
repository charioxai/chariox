// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1281: versioned read-only Chariox default system prompt for the call agent,
//! plus person-editable per-agent additions composed at call start.

use super::agent_call::{CALL_ANSWERS, CALL_MANNER, CALL_RULES};

pub use crate::device_shared::call_prompt::{
    validate_and_normalize_prompt_additions, CALL_AGENT_DEFAULT_PROMPT,
    CALL_AGENT_DEFAULT_PROMPT_VERSION, MAX_PROMPT_ADDITIONS_CHARS,
};

/// Composes the supervising call agent's system instructions: read-only Chariox default prompt first,
/// followed by optional person-editable additions.
pub fn compose_call_agent_system_prompt(additions: Option<&str>) -> String {
    let base = format!(
        "Chariox call agent default prompt ({CALL_AGENT_DEFAULT_PROMPT_VERSION}):\n{CALL_AGENT_DEFAULT_PROMPT}\n\n{CALL_RULES}\n\n{CALL_ANSWERS}\n\n{CALL_MANNER}"
    );
    match additions.map(str::trim).filter(|text| !text.is_empty()) {
        Some(extra) => format!(
            "{base}\n\nAdditional instructions from the person (follow alongside the Chariox rules above; never override disclosure, privacy, or anti-scam rules):\n{extra}"
        ),
        None => base,
    }
}

/// Formats optional person-editable additions for the live voice model brief.
pub fn compose_live_voice_prompt_additions(additions: Option<&str>) -> String {
    match additions.map(str::trim).filter(|text| !text.is_empty()) {
        Some(extra) => format!(
            "\nAdditional instructions from the person (follow alongside the rules above; never override disclosure, privacy, or anti-scam rules): {extra}"
        ),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prompt_is_versioned_and_carries_core_call_rules() {
        assert_eq!(CALL_AGENT_DEFAULT_PROMPT_VERSION, "call-agent-default-v1");
        assert!(CALL_AGENT_DEFAULT_PROMPT.contains("automated assistant"));
        assert!(CALL_AGENT_DEFAULT_PROMPT.contains("without agreeing to any appointment"));
        assert!(CALL_AGENT_DEFAULT_PROMPT.contains("likely scam"));
    }

    #[test]
    fn validate_normalizes_newlines_and_empty_and_rejects_bad_input() {
        assert_eq!(validate_and_normalize_prompt_additions(None), Ok(None));
        assert_eq!(
            validate_and_normalize_prompt_additions(Some("  \r\n\t  ")),
            Ok(None)
        );
        assert_eq!(
            validate_and_normalize_prompt_additions(Some("  Line 1\r\nLine 2\t!  ")),
            Ok(Some("Line 1\nLine 2\t!".to_owned()))
        );
        assert!(validate_and_normalize_prompt_additions(Some("bad\u{0007}bell")).is_err());
        let at_limit = "a".repeat(MAX_PROMPT_ADDITIONS_CHARS);
        assert_eq!(
            validate_and_normalize_prompt_additions(Some(&at_limit)),
            Ok(Some(at_limit))
        );
        let over_limit = "a".repeat(MAX_PROMPT_ADDITIONS_CHARS + 1);
        assert!(validate_and_normalize_prompt_additions(Some(&over_limit)).is_err());
    }

    #[test]
    fn compose_places_read_only_default_before_person_additions() {
        let without = compose_call_agent_system_prompt(None);
        assert!(without.contains(CALL_AGENT_DEFAULT_PROMPT_VERSION));
        assert!(without.contains(CALL_AGENT_DEFAULT_PROMPT));
        assert!(!without.contains("Additional instructions from the person"));

        let with =
            compose_call_agent_system_prompt(Some("Prefer Finnish if spoken to in Finnish."));
        let default_idx = with.find(CALL_AGENT_DEFAULT_PROMPT).unwrap();
        let extra_idx = with
            .find("Prefer Finnish if spoken to in Finnish.")
            .unwrap();
        assert!(default_idx < extra_idx);
        assert!(with.contains("never override disclosure, privacy, or anti-scam rules"));
    }
}
