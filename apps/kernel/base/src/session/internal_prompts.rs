//! MP-08 / MP-10 / MP-11: kernel instructions are agent-only. A completion
//! check's whole turn (instruction, receipt reply, tool/status records) stays
//! agent-only; replies to the other kernel instructions remain ordinary
//! provider output and only their instruction echo is hidden.
use super::PromptOrigin;

pub const WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX: &str = "workflow-output-follow-up-";
pub const WORKFLOW_PROOF_FOLLOW_UP_PREFIX: &str = "workflow-output-follow-up-proof-";
pub const USAGE_RESUME_PROMPT_PREFIX: &str = "usage-resume-";

pub fn is_output_follow_up_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX)
        && !prompt_id.starts_with(WORKFLOW_PROOF_FOLLOW_UP_PREFIX)
}

pub fn workflow_proof_follow_up_prompt_id(previous_prompt_id: &str) -> String {
    if let Some(rest) = previous_prompt_id.strip_prefix(WORKFLOW_PROOF_FOLLOW_UP_PREFIX) {
        if let Some((round_str, base)) = rest.split_once('-') {
            if let Ok(round) = round_str.parse::<u32>() {
                if round >= 1 && !base.is_empty() {
                    return format!(
                        "{WORKFLOW_PROOF_FOLLOW_UP_PREFIX}{}-{base}",
                        round.saturating_add(1)
                    );
                }
            }
        }
    }
    format!("{WORKFLOW_PROOF_FOLLOW_UP_PREFIX}1-{previous_prompt_id}")
}

/// Returns the immediate predecessor prompt ID for a workflow output or proof follow-up prompt.
pub fn workflow_follow_up_previous_prompt_id(prompt_id: &str) -> Option<String> {
    if let Some(rest) = prompt_id.strip_prefix(WORKFLOW_PROOF_FOLLOW_UP_PREFIX) {
        if let Some((round_str, base)) = rest.split_once('-') {
            if let Ok(round) = round_str.parse::<u32>() {
                if round >= 1 && !base.is_empty() {
                    return if round == 1 {
                        Some(base.to_string())
                    } else {
                        Some(format!(
                            "{WORKFLOW_PROOF_FOLLOW_UP_PREFIX}{}-{base}",
                            round - 1
                        ))
                    };
                }
            }
        }
    }
    prompt_id
        .strip_prefix(WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Returns the original root workflow prompt ID after stripping any output/proof follow-up prefix.
pub fn workflow_follow_up_root_prompt_id(prompt_id: &str) -> Option<&str> {
    let mut current = prompt_id;
    let mut stripped = false;
    if let Some(rest) = current.strip_prefix(WORKFLOW_PROOF_FOLLOW_UP_PREFIX) {
        if let Some((round_str, base)) = rest.split_once('-') {
            if round_str.parse::<u32>().is_ok_and(|round| round >= 1) && !base.is_empty() {
                current = base;
                stripped = true;
            }
        }
    }
    if let Some(base) = current
        .strip_prefix(WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX)
        .filter(|id| !id.is_empty())
    {
        current = base;
        stripped = true;
    }
    (stripped && !current.is_empty()).then_some(current)
}

pub fn is_internal_prompt_echo_id(prompt_id: &str) -> bool {
    crate::durable_state::agent_lifecycle::goals::is_completion_check_prompt_id(prompt_id)
        || crate::durable_state::agent_lifecycle::goals::is_correction_prompt_id(prompt_id)
        || crate::durable_state::agent_lifecycle::goals::is_owner_resume_prompt_id(prompt_id)
        || crate::durable_state::agent_lifecycle::goals::is_goal_continuation_prompt_id(prompt_id)
        || crate::durable_state::agent_lifecycle::goals::is_catalog_continuation_prompt_id(
            prompt_id,
        )
        || is_agent_inbox_prompt_id(prompt_id)
        || is_usage_resume_prompt_id(prompt_id)
        || prompt_id.starts_with(WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX)
}

pub fn is_agent_inbox_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with("agent-event-")
}

pub fn is_usage_resume_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(USAGE_RESUME_PROMPT_PREFIX)
}

/// True for the completion check turn's instruction, reply and tool/status
/// records, addressed by origin or by `goal-check-{task}-{revision}-{count}`.
pub fn is_internal_prompt_turn(origin: Option<PromptOrigin>, prompt_id: Option<&str>) -> bool {
    origin == Some(PromptOrigin::CompletionCheck)
        || prompt_id.is_some_and(
            crate::durable_state::agent_lifecycle::goals::is_completion_check_prompt_id,
        )
}
