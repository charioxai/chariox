// SPDX-License-Identifier: AGPL-3.0-only

//! A failed SQLite transaction cannot say the provider already answered.
//! Reserve real blocks while writable and keep only protected transcript rows.
//! The live writer is still authoritative until a restart.
use super::*;
use crate::history::{SessionHistoryEntry, SessionHistoryEntryKind};
use crate::provider::FinishedProviderOutputPollJob;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Mutex as StdMutex, PoisonError};

const SLOT: usize = 256 * 1024;
const SLOTS: usize = 4;
const HEADER: usize = 32 + 32 + 4;
type Key = [u8; 32];

pub(super) fn turn_key(room: &str, agent: &str, prompt: &str) -> Key {
    let mut hash = Sha256::new();
    for field in [room, agent, prompt] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    hash.finalize().into()
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Recovery {
    first_sequence: u64,
    entries: Vec<SessionHistoryEntry>,
    finished: bool,
    stopped: bool,
}

struct Slots {
    file: std::fs::File,
    keys: [Key; SLOTS],
}

impl Slots {
    fn open(database: &std::path::Path) -> std::io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(database.with_added_extension("unsaved-turns"))?;
        let length = file.metadata()?.len() as usize;
        if length < SLOT * SLOTS {
            file.seek(SeekFrom::End(0))?;
            file.write_all(&vec![0; SLOT * SLOTS - length])?;
            file.sync_all()?;
        }
        let mut keys = [[0; 32]; SLOTS];
        for (i, key) in keys.iter_mut().enumerate() {
            file.seek(SeekFrom::Start((i * SLOT) as u64))?;
            file.read_exact(key)?;
        }
        Ok(Self { file, keys })
    }

    fn put(&mut self, key: Key, value: Option<&Recovery>) -> std::io::Result<bool> {
        let mut slot = vec![0; SLOT];
        let mut fits = true;
        let mut index = self.keys.iter().position(|k| *k == key);
        if let Some(record) = value {
            if index.is_none() {
                index = self.keys.iter().position(|k| *k == [0; 32]);
            }
            slot[..32].copy_from_slice(&key);
            // An oversized or interrupted write still leaves the identity so
            // recovery explains the loss instead of repeating a delivered task.
            let mut out = std::io::Cursor::new(&mut slot[HEADER..]);
            fits = serde_json::to_writer(&mut out, record).is_ok();
            if fits {
                let length = out.position() as usize;
                let digest = Sha256::digest(&slot[HEADER..HEADER + length]);
                slot[32..64].copy_from_slice(&digest);
                slot[64..HEADER].copy_from_slice(&(length as u32).to_le_bytes());
            } else {
                slot[HEADER..].fill(0);
            }
        }
        let Some(i) = index else {
            return Ok(value.is_none());
        };
        self.file.seek(SeekFrom::Start((i * SLOT) as u64))?;
        self.file.write_all(&slot)?;
        self.file.sync_data()?;
        self.keys[i].copy_from_slice(&slot[..32]);
        Ok(fits)
    }

    fn read(&mut self, key: &Key) -> Option<Recovery> {
        let i = self.keys.iter().position(|k| k == key)?;
        let mut slot = vec![0; SLOT];
        let mut read = || -> Option<Recovery> {
            self.file.seek(SeekFrom::Start((i * SLOT) as u64)).ok()?;
            self.file.read_exact(&mut slot).ok()?;
            let len = u32::from_le_bytes(slot[64..HEADER].try_into().ok()?) as usize;
            let data = slot.get(HEADER..HEADER + len)?;
            if Sha256::digest(data)[..] != slot[32..64] {
                return None;
            }
            serde_json::from_slice(data).ok()
        };
        Some(read().unwrap_or_default())
    }
}

pub(super) struct RestartRecords(StdMutex<Option<Slots>>);
impl RestartRecords {
    pub(super) fn open(database: &std::path::Path) -> Self {
        let slots = Slots::open(database)
            .inspect_err(
                |error| tracing::warn!(%error,"could not reserve space for unsaved answers"),
            )
            .ok();
        Self(StdMutex::new(slots))
    }

    pub(super) fn write(&self, key: Key, record: Option<&Recovery>) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        guard.as_mut().is_some_and(|slots| {
            slots
                .put(key, record)
                .inspect_err(|error| tracing::error!(%error,"could not update unsaved answer"))
                .unwrap_or(false)
        })
    }

    pub(super) fn stop(&self, key: Key) {
        self.write(
            key,
            Some(&Recovery {
                stopped: true,
                ..Default::default()
            }),
        );
    }

    pub(super) fn get(&self, key: &Key) -> Option<Recovery> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()?
            .read(key)
    }
}

impl KernelRuntimeState {
    pub(super) fn pending_answer(
        &self,
        room: &str,
        agent: &str,
        run: &str,
        prompt: Option<&crate::session::PromptQueueItem>,
        jobs: &[FinishedProviderOutputPollJob],
        finished: bool,
    ) -> Recovery {
        let owned = &self.owned;
        if !owned.operational_history_store.capture_enabled() {
            return Recovery::default();
        }
        let mut answer = self.provider_history_appends.refused_answer(run);
        let id = prompt.map(|prompt| prompt.id().to_owned());
        answer.finished = finished
            && owned
                .structured_output_records
                .terminal_outcome(run, &id)
                .is_none();
        if !jobs.is_empty() && self.turn_holds_call_words(room, agent, prompt) {
            return answer;
        }
        // Accounting or session persistence can fail before the writer sees
        // the chunks. Only keep plain answers, using the normal protection.
        for job in jobs {
            let Ok(Some(batch)) = &job.result else {
                continue;
            };
            answer.finished = batch.prompt_completed
                && batch.terminal_failure.is_none()
                && !batch.explicit_provider_error;
            for chunk in &batch.chunks {
                if chunk.kind != crate::terminal::TerminalOutputKind::ProviderOutput {
                    continue;
                }
                let entry = SessionHistoryEntry::provider_output(
                    room,
                    run,
                    Some(agent),
                    chunk.kind.clone(),
                    chunk.merge_key.clone(),
                    String::from_utf8_lossy(&chunk.bytes).into_owned(),
                );
                let protected = owned
                    .room_secret_observations
                    .protect_transcript_entry(entry);
                answer.entries.push(protected);
            }
        }
        if answer.first_sequence == 0 {
            answer.first_sequence = owned.operational_history_store.reserve_sequence();
        }
        answer
    }

    pub(super) async fn restore_answer(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        record: Recovery,
    ) -> Result<bool, DaemonError> {
        if record.stopped || prompt.status() == crate::session::PromptStatus::Cancelling {
            return Ok(false);
        }
        let Some(run) = prompt.durable_delivery_provider_run_id() else {
            return Ok(false);
        };
        let owned = &self.owned;
        if !record.entries.is_empty() {
            // A crash can land between the history commit and the prompt
            // settlement. Only this prompt's rows after the refusal count.
            let saved = owned
                .operational_history_store
                .load_session_events_for_agent_sequence_range(
                    room,
                    agent,
                    record.first_sequence,
                    i64::MAX as u64,
                )?;
            let mut saved = saved
                .iter()
                .filter(|e| {
                    e.prompt_id.as_deref() == Some(prompt.id())
                        && e.provider_run_id.as_deref() == Some(run)
                })
                .filter_map(|e| e.to_session_history_entry())
                .filter(|e| e.kind == SessionHistoryEntryKind::ProviderOutput);
            let mut missing = Vec::new();
            for entry in record.entries {
                if entry.session_id != room
                    || entry.agent_id.as_deref() != Some(agent)
                    || entry.provider_run_id.as_deref() != Some(run)
                    || entry.kind != SessionHistoryEntryKind::ProviderOutput
                {
                    return Ok(false);
                }
                if !saved
                    .next()
                    .is_some_and(|e| e.text == entry.text && e.merge_key == entry.merge_key)
                {
                    missing.push(entry);
                }
            }
            let prepared = owned.prepare_history_entries(room, missing);
            owned.append_prepared_history_entries(prepared)?;
        }
        if !record.finished {
            return Ok(false);
        }
        self.complete_local_prompt_of_run(room, agent, Some(run), Some(prompt.id()))
            .await?;
        self.recover_queue_head_after_restart(room, agent)?;
        Ok(true)
    }
}

impl Recovery {
    pub(super) fn from_events(events: &[crate::history::HistoryEvent]) -> Self {
        let entries = events
            .iter()
            .filter_map(|event| event.to_session_history_entry())
            .filter(|entry| entry.kind == SessionHistoryEntryKind::ProviderOutput)
            .collect();
        Self {
            first_sequence: events.first().map_or(0, |e| e.sequence),
            entries,
            ..Default::default()
        }
    }
}
