//! Row 1409: which turns were spoken on this device while it was locked, and which turns and agents they gave work to.
//! Work that such a turn sets up for later was spoken there too, so this is kept, also over a restart.
use std::collections::HashSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Older ones are dropped when the machine's Chariox starts.
const KEPT: usize = 5_000;

pub(crate) struct SpokenTurns {
    /// One id a line, the newest last.
    file: PathBuf,
    known: Mutex<HashSet<String>>,
}

impl SpokenTurns {
    pub(crate) fn load(file: PathBuf) -> Self {
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "the list of turns spoken on the locked device could not be read");
                }
                String::new()
            }
        };
        let lines = text.lines().collect::<Vec<_>>();
        let kept = &lines[lines.len().saturating_sub(KEPT)..];
        if kept.len() < lines.len() {
            if let Err(error) = std::fs::write(&file, kept.join("\n") + "\n") {
                tracing::warn!(%error, "the list of turns spoken on the locked device could not be shortened");
            }
        }
        Self {
            known: Mutex::new(kept.iter().map(|id| (*id).to_owned()).collect()),
            file,
        }
    }

    fn known(&self) -> MutexGuard<'_, HashSet<String>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `id` is a turn or an agent.
    pub(crate) fn add(&self, id: &str) {
        let mut known = self.known();
        if !known.insert(id.to_owned()) {
            return;
        }
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
            .and_then(|mut file| writeln!(file, "{id}"));
        if let Err(error) = written {
            // It counts until the next start.
            tracing::warn!(%error, "a turn spoken on the locked device could not be written down");
        }
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.known().contains(id)
    }

    /// `to` goes on with what `from` began.
    pub(crate) fn hand_on(&self, from: &str, to: &str) {
        if self.has(from) {
            self.add(to);
        }
    }

    /// Whether a message or a wake comes from a spoken turn.
    pub(crate) fn sent(&self, payload: &serde_json::Value) -> bool {
        let known = self.known();
        !known.is_empty()
            && ["sender_prompt_id", "task_id", "work_id"]
                .iter()
                .any(|key| {
                    [
                        payload.get(key),
                        payload.pointer(&format!("/public_answer/{key}")),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|id| id.as_str().is_some_and(|id| known.contains(id)))
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_spoken_turn_hands_on_is_known_also_after_a_restart_and_nothing_else_is() {
        let temp = crate::test_support::TestTempDir::new("spoken-turns");
        let file = temp.path().join("spoken-turns");
        let spoken = SpokenTurns::load(file.clone());
        let from = |key: &str, id: &str| serde_json::json!({ key: id });
        assert!(!spoken.sent(&from("sender_prompt_id", "turn")));
        spoken.add("turn");
        for key in ["sender_prompt_id", "task_id", "work_id"] {
            assert!(spoken.sent(&from(key, "turn")), "{key}");
            assert!(!spoken.sent(&from(key, "another")), "{key}");
            assert!(spoken.sent(&serde_json::json!({ "public_answer": { key: "turn" } })));
        }
        // Words that only look like it are words.
        assert!(!spoken.sent(&from("message", "turn")));
        spoken.hand_on("turn", "next");
        spoken.hand_on("typed", "typed-next");
        let restarted = SpokenTurns::load(file);
        for known in [&spoken, &restarted] {
            assert!(known.has("turn") && known.has("next"));
            assert!(!known.has("typed") && !known.has("typed-next"));
        }
    }

    #[test]
    fn the_list_does_not_grow_for_ever() {
        let temp = crate::test_support::TestTempDir::new("spoken-turns-long");
        let file = temp.path().join("spoken-turns");
        let ids = (0..KEPT + 3)
            .map(|id| format!("turn-{id}\n"))
            .collect::<String>();
        std::fs::write(&file, ids).unwrap();
        let spoken = SpokenTurns::load(file.clone());
        assert!(!spoken.has("turn-2") && spoken.has("turn-3"));
        assert_eq!(std::fs::read_to_string(file).unwrap().lines().count(), KEPT);
    }
}
