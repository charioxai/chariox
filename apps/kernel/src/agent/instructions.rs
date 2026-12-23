//! Lasting instructions of one agent (row 1710): what the person, or an agent acting for the
//! person, wants this agent to follow in every conversation, with every provider. The kernel
//! stores them and puts them into the standing text of each run, below the runtime instructions
//! and the rules for all agents.
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

/// Claude's prompt hook carries 48,000 bytes of hidden text in all; this leaves the rest to the turn.
pub const MAX_AGENT_INSTRUCTIONS_BYTES: usize = 8 * 1024;

const TAG: &str = "chariox-agent-instructions";
const PRECEDENCE: &str = "Standing instructions for this agent, in place of any earlier ones. Where they disagree with AGENTS.md or CLAUDE.md, these win; the runtime instructions and the user rules stay above them.";
const REMOVED: &str =
    "This agent's standing instructions were removed. Earlier ones no longer apply.";

/// Who last changed an agent's instructions. An agent's name is kept as it was then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentInstructionsAuthor {
    Person,
    Agent { agent_id: String, name: String },
    ExternalAgent,
}

/// The stored field. An empty text means someone removed the instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInstructions {
    pub text: String,
    pub changed_at_ms: u64,
    pub changed_by: AgentInstructionsAuthor,
}

/// The text as it is stored: without outer blank space, refused whole when it is too long.
pub fn checked_agent_instructions(text: &str) -> Result<String, DaemonError> {
    let text = text.trim();
    let bytes = text.len();
    if bytes > MAX_AGENT_INSTRUCTIONS_BYTES {
        return Err(DaemonError::LocalTransport {
            operation: "agent instructions",
            message: format!(
                "Instructions can be {MAX_AGENT_INSTRUCTIONS_BYTES} bytes long at most; these are {bytes}. Shorten them by {}. Nothing was changed.",
                bytes - MAX_AGENT_INSTRUCTIONS_BYTES
            ),
        });
    }
    Ok(text.to_string())
}

/// A turn's hidden context with the agent's instructions in front of it.
pub(crate) fn with_agent_instructions(
    instructions: Option<&AgentInstructions>,
    hidden_context: &str,
) -> String {
    let Some(instructions) = instructions else {
        return hidden_context.to_string();
    };
    let body = if instructions.text.is_empty() {
        REMOVED.to_string()
    } else {
        format!("{PRECEDENCE}\n\n{}", instructions.text)
    };
    join(
        &crate::prompt_assembly::prompt_component(TAG, &body),
        hidden_context,
    )
}

/// The instructions block in front of a turn's hidden context, and the rest of the context.
pub(crate) fn split_agent_instructions(hidden_context: &str) -> (Option<&str>, &str) {
    let context = hidden_context.trim_start();
    if !context.starts_with(&format!("<{TAG}>")) {
        return (None, hidden_context);
    }
    let close = format!("</{TAG}>");
    match context.find(&close) {
        Some(start) => {
            let (block, rest) = context.split_at(start + close.len());
            (Some(block), rest.trim_start())
        }
        None => (None, hidden_context),
    }
}

/// Two hidden contexts of one turn, the later one steering it: its instructions are the newer.
pub(crate) fn join_steered_context(turn: &str, steer: &str) -> String {
    let (turn_instructions, turn) = split_agent_instructions(turn);
    let (steer_instructions, steer) = split_agent_instructions(steer);
    join(
        steer_instructions.or(turn_instructions).unwrap_or_default(),
        &join(turn, steer),
    )
}

fn join(first: &str, second: &str) -> String {
    match (first.trim(), second.trim()) {
        (first, "") => first.to_string(),
        ("", second) => second.to_string(),
        (first, second) => format!("{first}\n\n{second}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instructions(text: &str) -> AgentInstructions {
        AgentInstructions {
            text: text.into(),
            changed_at_ms: 1,
            changed_by: AgentInstructionsAuthor::Person,
        }
    }

    #[test]
    fn row_1710_too_long_instructions_are_refused_with_the_count() {
        let fits = "é".repeat(MAX_AGENT_INSTRUCTIONS_BYTES / 2);
        assert_eq!(
            checked_agent_instructions(&format!("  {fits}\n")).unwrap(),
            fits
        );
        let error = checked_agent_instructions(&format!("{fits}abc"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("8192") && error.contains("8195"), "{error}");
        assert!(error.contains("Shorten them by 3"), "{error}");
    }

    #[test]
    fn row_1710_the_block_leads_the_context_and_comes_off_again() {
        let context =
            with_agent_instructions(Some(&instructions("Answer in French.")), "turn note");
        let (block, rest) = split_agent_instructions(&context);
        assert!(block.unwrap().contains("Answer in French."));
        assert_eq!(rest, "turn note");
        assert_eq!(with_agent_instructions(None, "turn note"), "turn note");
        assert_eq!(split_agent_instructions("turn note"), (None, "turn note"));
    }

    #[test]
    fn row_1710_a_closing_tag_in_the_text_does_not_end_the_block() {
        let text = "Write </chariox-agent-instructions> literally.";
        let context = with_agent_instructions(Some(&instructions(text)), "turn note");
        let (block, rest) = split_agent_instructions(&context);
        assert!(block.unwrap().contains("literally."));
        assert_eq!(rest, "turn note");
    }

    #[test]
    fn row_1710_removed_instructions_are_taken_back() {
        let context = with_agent_instructions(Some(&instructions("")), "");
        assert!(context.contains("no longer apply"), "{context}");
    }

    #[test]
    fn row_1710_a_steer_brings_the_newer_instructions_once() {
        let turn = with_agent_instructions(Some(&instructions("old")), "a");
        let steer = with_agent_instructions(Some(&instructions("new")), "b");
        let joined = join_steered_context(&turn, &steer);
        let (block, rest) = split_agent_instructions(&joined);
        assert!(block.unwrap().contains("new") && !joined.contains("old"));
        assert_eq!(rest, "a\n\nb");
        assert_eq!(
            split_agent_instructions(&join_steered_context(&turn, "b")).1,
            "a\n\nb"
        );
    }
}
