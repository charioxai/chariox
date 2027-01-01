// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1967: a call before this version left its words in the call agent's Room. They are taken out once; what stays
//! is "Phone call from Mia Berg", as a call leaves it now.
use rusqlite::params;

use crate::error::DaemonError;

use super::{
    operational_history_error, public_history, searchable_metadata, HistoryEvent,
    OperationalHistoryStore, STEERING_PROMPT_MERGE_KEY_PREFIX,
};

/// The first line of the turn that the kernel started for a call, when this is such a prompt with the call's words.
fn heading_of_old_call(prompt: &str) -> Option<&str> {
    let (heading, rest) = prompt.split_once(" (call ")?;
    let of_a_call =
        heading.starts_with("Phone call from ") || heading.starts_with("Phone call to ");
    (of_a_call && rest.contains("\n\nYou are on the call now. ")).then_some(heading)
}

impl OperationalHistoryStore {
    /// How many old calls lost their words in this Room. After the first time there are none.
    pub fn take_out_old_call_turns(&self, session_id: &str) -> Result<usize, DaemonError> {
        const OPERATION: &str = "take the words of old calls out of the Room";
        let failed = |error| operational_history_error(OPERATION, error);
        let _public_guard = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let mut connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: OPERATION,
                    message: error.to_string(),
                })?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(failed)?;
        let prompts = {
            let mut statement = transaction
                .prepare(
                    "SELECT event_json FROM history_events
                     WHERE session_id = ?1 AND kind = 'user_prompt' AND content LIKE 'Phone call %(call %'",
                )
                .map_err(failed)?;
            let rows = statement
                .query_map([session_id], |row| row.get::<_, String>(0))
                .map_err(failed)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(failed)?;
            rows.iter()
                .filter_map(|row| serde_json::from_str::<HistoryEvent>(row).ok())
                .filter_map(|event| {
                    let heading = heading_of_old_call(event.content.as_deref()?)?.to_owned();
                    Some((event, heading))
                })
                .collect::<Vec<_>>()
        };
        if prompts.is_empty() {
            return Ok(0);
        }
        let steering = format!("{STEERING_PROMPT_MERGE_KEY_PREFIX}%");
        for (mut event, heading) in prompts.iter().cloned() {
            // All of the turn is about the call; what came between two turns has no prompt of its own.
            let turn = "session_id = ?1 AND agent_id IS ?2 AND event_id <> ?3 AND (prompt_id = ?4 OR (
                    prompt_id IS NULL AND sequence > ?5 AND sequence < COALESCE((
                        SELECT MIN(sequence) FROM history_events
                        WHERE session_id = ?1 AND agent_id IS ?2 AND kind = 'user_prompt' AND sequence > ?5
                            AND COALESCE(merge_key, '') NOT LIKE ?6
                    ), 9223372036854775807)))";
            let turn_of = params![
                session_id,
                event.agent_id,
                event.event_id,
                event.prompt_id,
                event.sequence as i64,
                steering
            ];
            transaction
                .execute(
                    &format!(
                        "DELETE FROM history_archive_outbox WHERE event_id = ?3 OR event_id IN (
                             SELECT event_id FROM history_events WHERE {turn})"
                    ),
                    turn_of,
                )
                .map_err(failed)?;
            transaction
                .execute(&format!("DELETE FROM history_events WHERE {turn}"), turn_of)
                .map_err(failed)?;
            transaction
                .execute(
                    "DELETE FROM history_agent_handoff_briefs WHERE session_id = ?1 AND agent_id = ?2",
                    params![session_id, event.agent_id],
                )
                .map_err(failed)?;
            event.content = Some(heading);
            let event_json = serde_json::to_string(&event).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: OPERATION,
                    message: error.to_string(),
                }
            })?;
            transaction
                .execute(
                    "UPDATE history_events SET content = ?2, metadata_text = ?3, event_json = ?4
                     WHERE event_id = ?1",
                    params![
                        event.event_id,
                        event.content,
                        searchable_metadata(&event),
                        event_json
                    ],
                )
                .map_err(failed)?;
            let roots = self.attachment_roots();
            crate::prompt_attachment_storage::ref_index::replace_refs_from_json(
                &transaction,
                crate::prompt_attachment_storage::ref_index::OWNER_HISTORY_EVENT,
                &event.event_id,
                event.session_id.as_deref(),
                event.agent_id.as_deref(),
                &event_json,
                &roots,
            )
            .map_err(failed)?;
            public_history::write_public_document(
                &transaction,
                &event,
                &self.public_history_projector,
            )
            .map_err(failed)?;
        }
        transaction.commit().map_err(failed)?;
        // Invalidate cached ranges before releasing the write lock so no subsequent insert
        // can reuse a deleted rowid ahead of a cached table frontier.
        self.rows_rewritten();
        // The write-ahead log still has the old pages.
        connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(failed)?;
        drop(connection);
        Ok(prompts.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryEventTurnContext, SessionHistoryEntry};
    use crate::terminal::TerminalOutputKind;

    #[test]
    fn row_1967_the_words_of_an_old_call_leave_the_room_and_everything_else_stays() {
        let dir = crate::test_support::TestTempDir::new("old-call-turns");
        let path = dir.path().join("history.db");
        let store = OperationalHistoryStore::open(path.clone()).unwrap();
        let turn = |prompt: Option<&str>| HistoryEventTurnContext {
            prompt_id: prompt.map(str::to_owned),
            ..Default::default()
        };
        let asks = |room: &str, id: &str, text: &str| {
            let entry = SessionHistoryEntry::user_prompt(room, "a-1", "agent-1", text);
            store.append_transcript(&entry, turn(Some(id))).unwrap();
        };
        let answers = |room: &str, id: Option<&str>, text: &str| {
            let entry = SessionHistoryEntry::provider_output(
                room,
                "run-1",
                Some("agent-1"),
                TerminalOutputKind::ProviderOutput,
                None,
                text.to_owned(),
            );
            store.append_transcript(&entry, turn(id)).unwrap();
        };
        let old_call =
            "Phone call from Mia Berg (call call-7). Ask about SECRETWORD.\n\nSECRETWORD \
                        Friday.\n\nYou are on the call now. Speak.";
        asks("phone", "p1", "What is the time?");
        answers("phone", Some("p1"), "It is noon.");
        asks("phone", "p2", old_call);
        answers("phone", Some("p2"), "She said SECRETWORD.");
        answers("phone", None, "Summary: SECRETWORD.");
        asks(
            "phone",
            "p3",
            "Phone call from Tom (call him back) is what I wrote.",
        );
        answers("phone", Some("p3"), "I will.");
        asks(
            "elsewhere",
            "p4",
            old_call.replace("SECRETWORD", "OTHERROOM").as_str(),
        );

        assert_eq!(store.take_out_old_call_turns("phone").unwrap(), 1);
        assert_eq!(store.take_out_old_call_turns("phone").unwrap(), 0);

        let texts: Vec<String> = store
            .connection
            .lock()
            .unwrap()
            .prepare("SELECT content FROM history_events ORDER BY sequence")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            texts[..5],
            [
                "What is the time?",
                "It is noon.",
                "Phone call from Mia Berg",
                "Phone call from Tom (call him back) is what I wrote.",
                "I will.",
            ]
        );
        assert!(texts[5].contains("OTHERROOM"), "another Room is untouched");
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let file = entry.unwrap().path();
            let bytes = std::fs::read(&file).unwrap();
            assert!(
                !bytes.windows(10).any(|part| part == b"SECRETWORD"),
                "{}",
                file.display()
            );
        }
    }
}
