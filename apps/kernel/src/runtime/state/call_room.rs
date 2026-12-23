// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1967: the words of a phone call are kept in one place, the call in Recents. The call agent gets and speaks them
//! in its turn; its Room keeps that there was a call, which tools it used, and a row that leads to the call.
use super::call_read::{other_side, without_words, CALL_TEXT_ROW};
use super::*;
use crate::local::CallSnapshot;
use crate::provider::ProviderPromptChunk;
use crate::session::PromptQueueItem;
use crate::terminal::TerminalOutputKind;

/// A turn the kernel starts for a call has this before its id, so that it is known after a restart too.
const CALL_TURN_PREFIX: &str = "phone-call-";

pub(super) fn call_turn_id(prompt_id: &str) -> String {
    format!("{CALL_TURN_PREFIX}{prompt_id}")
}

/// Leaves of an agent's output on a call which tools it used, and an error: all it writes or thinks is about the call.
pub(super) fn take_out_call_words(chunks: &mut Vec<ProviderPromptChunk>) {
    chunks.retain_mut(|chunk| match chunk.kind {
        TerminalOutputKind::ProviderError => true,
        TerminalOutputKind::ProviderTool => {
            let row = serde_json::from_slice(&chunk.bytes)
                .ok()
                .and_then(without_words);
            row.map(|row| chunk.bytes = row).is_some()
        }
        _ => false,
    });
}

impl KernelRuntimeState {
    /// Whether what the agent puts out now belongs to a call: while it is on one, and in the turn the kernel started
    /// for one. When the person asked, in their own message or by writing into the turn, they get the answer once the
    /// call is over.
    pub(super) fn turn_holds_call_words(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: Option<&PromptQueueItem>,
    ) -> bool {
        let calls = &self.owned.calls;
        if calls.active_agent_call_of(session_id, agent_id).is_some() {
            return true;
        }
        match prompt {
            Some(prompt) => {
                prompt.id().starts_with(CALL_TURN_PREFIX) && prompt.person_asked_at_ms().is_none()
            }
            // What comes after the turn has ended is still its own, until the agent has left its summary.
            None => calls.agent_call_of(session_id, agent_id).is_some(),
        }
    }

    /// Calls from before row 1967 left their words in the Room; after the first start there are none.
    pub(super) async fn take_out_old_call_words(&self) {
        let Some(bound) = self.owned.calls.call_agent_ref() else {
            return;
        };
        let history = self.owned.operational_history_store.clone();
        let cleaned =
            tokio::task::spawn_blocking(move || history.take_out_old_call_turns(&bound.session_id))
                .await;
        let error = match cleaned {
            Ok(Ok(_)) => return,
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        crate::logging::warn_with_fields(
            "calls.agent",
            "the words of old calls could not be taken out of the call agent's Room",
            serde_json::json!({ "error": error }),
        );
    }

    /// "The text of this call is in Recents", once for each call.
    pub(super) fn show_call_in_room(&self, session_id: &str, agent_id: &str, call: &CallSnapshot) {
        let key = format!("call-room:{}", call.call_id);
        if self
            .owned
            .latest_kernel_tool_row(session_id, agent_id, &key)
            .is_some()
        {
            return;
        }
        let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        else {
            return;
        };
        let row = serde_json::json!({
            "tool": CALL_TEXT_ROW, "id": key, "status": "completed",
            "input": {
                "with": other_side(call), "call_started_at_ms": call.started_at_ms, "call_id": call.call_id,
                "kept": "recents",
            },
        });
        self.owned
            .write_kernel_tool_row(session_id, agent_id, run.id(), &key, row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_1967_a_turn_on_a_call_keeps_its_tools_and_no_word() {
        let chunk = |kind, bytes: String| ProviderPromptChunk {
            kind,
            merge_key: Some("m".into()),
            bytes: bytes.into_bytes(),
        };
        let tool = |output: serde_json::Value| {
            serde_json::json!({
                "id": "t1", "tool": "WebSearch", "title": "WORDS", "status": "completed",
                "input": { "query": "WORDS" }, "output": output, "raw": "WORDS",
            })
            .to_string()
        };
        let mut chunks = vec![
            chunk(TerminalOutputKind::ProviderReasoning, "WORDS".into()),
            chunk(TerminalOutputKind::ProviderOutput, "WORDS".into()),
            chunk(TerminalOutputKind::PromptEcho, "WORDS".into()),
            chunk(TerminalOutputKind::ContextCompacted, "WORDS".into()),
            chunk(TerminalOutputKind::ProviderStatus, "WORDS".into()),
            chunk(TerminalOutputKind::ProviderTool, tool("WORDS".into())),
            chunk(
                TerminalOutputKind::ProviderTool,
                tool(serde_json::Value::Null),
            ),
            chunk(TerminalOutputKind::ProviderTool, "not a row WORDS".into()),
            chunk(TerminalOutputKind::ProviderError, "no connection".into()),
        ];
        take_out_call_words(&mut chunks);
        let kept = chunks
            .iter()
            .map(|chunk| String::from_utf8_lossy(&chunk.bytes).into_owned())
            .collect::<Vec<_>>();
        assert_eq!(kept.len(), 3, "{kept:?}");
        assert!(!kept.concat().contains("WORDS"), "{kept:?}");
        assert!(kept[0].contains("WebSearch") && kept[0].contains("t1"));
        assert_eq!(kept[2], "no connection");
    }
}
