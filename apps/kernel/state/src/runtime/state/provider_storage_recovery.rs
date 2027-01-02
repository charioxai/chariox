// SPDX-License-Identifier: AGPL-3.0-only

//! A failed SQLite transaction cannot say the provider already answered.
//! Reserve real blocks while writable and keep only protected transcript rows.
//! The live writer is still authoritative until a restart.
use super::*;
use crate::history::{SessionHistoryEntry, SessionHistoryEntryKind};
use crate::provider::{FinishedProviderOutputPollJob, ProviderRunTermination, TurnOutcome};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Mutex as StdMutex, PoisonError};

const SLOT: usize = 256 * 1024;
const SLOTS: usize = 4;
const RECORD_BYTES: usize = SLOT * SLOTS;
// Some volumes charge even an overwrite against available space. Release
// only our padding, in small steps, leaving every record in place.
const BLOCK: usize = 4096;
const PADDING_STEP: usize = BLOCK * 4;
const RESERVE: usize = RECORD_BYTES + 2 * SLOTS * PADDING_STEP;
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
    status: AnswerStatus,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
enum AnswerStatus {
    #[default]
    Incomplete,
    Stopped,
    Complete,
    Failed {
        outcome: TurnOutcome,
        termination: Option<ProviderRunTermination>,
    },
}

impl Recovery {
    pub(super) fn stopped(&self) -> bool {
        matches!(self.status, AnswerStatus::Stopped)
    }

    pub(super) fn settled(&self) -> bool {
        matches!(
            self.status,
            AnswerStatus::Complete | AnswerStatus::Failed { .. }
        )
    }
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
        if length < RECORD_BYTES {
            file.seek(SeekFrom::End(0))?;
            file.write_all(&vec![0; RECORD_BYTES - length])?;
            file.sync_all()?;
        }
        let mut keys = [[0; 32]; SLOTS];
        for (i, key) in keys.iter_mut().enumerate() {
            file.seek(SeekFrom::Start((i * SLOT) as u64))?;
            file.read_exact(key)?;
        }
        let mut slots = Self { file, keys };
        slots.replenish_padding();
        Ok(slots)
    }

    fn replenish_padding(&mut self) {
        // A restart may still be short of space. Failure to top up must
        // never hide a previously saved answer.
        let result = self.file.seek(SeekFrom::End(0)).and_then(|length| {
            let missing = RESERVE.saturating_sub(length as usize);
            if missing != 0 {
                self.file.write_all(&vec![0; missing])?;
                self.file.sync_data()?;
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not replenish unsaved answer reserve");
        }
    }

    fn write_slot(&mut self, index: usize, slot: &[u8]) -> std::io::Result<()> {
        for (i, block) in slot.chunks(BLOCK).enumerate() {
            let offset = index * SLOT + i * BLOCK;
            loop {
                self.file.seek(SeekFrom::Start(offset as u64))?;
                match self.file.write_all(block) {
                    Ok(()) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::StorageFull => {
                        let length = self.file.metadata()?.len() as usize;
                        if length <= RECORD_BYTES {
                            return Err(error);
                        }
                        self.file
                            .set_len((length - PADDING_STEP).max(RECORD_BYTES) as u64)?;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        self.file.sync_data()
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
        self.write_slot(i, &slot)?;
        self.keys[i].copy_from_slice(&slot[..32]);
        if value.is_none() {
            self.replenish_padding();
        }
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

pub(super) struct RestartRecords(StdMutex<Option<Slots>>, std::path::PathBuf);
impl RestartRecords {
    pub(super) fn open(database: &std::path::Path) -> Self {
        let slots = Slots::open(database)
            .inspect_err(
                |error| tracing::warn!(%error,"could not reserve space for unsaved answers"),
            )
            .ok();
        Self(StdMutex::new(slots), database.to_owned())
    }

    pub(super) fn write(&self, key: Key, record: Option<&Recovery>) -> bool {
        self.write_if(key, record, || true)
    }

    pub(super) fn write_if(
        &self,
        key: Key,
        record: Option<&Recovery>,
        current: impl FnOnce() -> bool,
    ) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !current() {
            return false;
        }
        if guard.is_none() {
            *guard = Slots::open(&self.1)
                .inspect_err(|error| tracing::warn!(%error,"could not reopen unsaved answers"))
                .ok();
        }
        guard.as_mut().is_some_and(|slots| {
            slots
                .put(key, record)
                .inspect_err(|error| tracing::error!(%error,"could not update unsaved answer"))
                .unwrap_or(false)
        })
    }

    // Only keys of active prompts can ever be claimed at restart. A crash
    // between settlement and clearing must not permanently consume a slot.
    pub(super) fn discard_stale(&self, sessions: &crate::session::SessionStateStore) {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(slots) = guard.as_mut() else { return };
        let mut stale: BTreeSet<_> = slots
            .keys
            .iter()
            .copied()
            .filter(|key| *key != [0; 32])
            .collect();
        if stale.is_empty() {
            return;
        }
        for room in sessions.list_all_sessions() {
            for (agent, state) in room.prompt_states() {
                if let Some(prompt) = state.active_prompt() {
                    stale.remove(&turn_key(room.id(), agent, prompt.id()));
                }
            }
        }
        for key in stale {
            if let Err(error) = slots.put(key, None) {
                tracing::warn!(%error, "could not clear stale unsaved answer");
            }
        }
    }

    pub(super) fn stop_if(&self, key: Key, current: impl FnOnce() -> bool) {
        self.write_if(
            key,
            Some(&Recovery {
                status: AnswerStatus::Stopped,
                ..Default::default()
            }),
            current,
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
        provider: &crate::provider::RuntimeProviderRun,
        prompt: Option<&crate::session::PromptQueueItem>,
        jobs: &[FinishedProviderOutputPollJob],
        finished: bool,
    ) -> Recovery {
        let owned = &self.owned;
        if !owned.operational_history_store.capture_enabled() {
            return Recovery::default();
        }
        let run = provider.id();
        let adapter = provider.adapter_key();
        let Some(active) = prompt else {
            return Recovery::default();
        };
        let mut answer = self
            .provider_history_appends
            .refused_answer(run, active.id());
        let id = Some(active.id().to_owned());
        let failed = |message: &str,
                      outcome: Option<TurnOutcome>,
                      mut termination: Option<ProviderRunTermination>| {
            let scrub = |text| owned.scrub_room_provider_diagnostic(room, text);
            if let Some(evidence) = &mut termination {
                evidence.reason = scrub(std::mem::take(&mut evidence.reason));
                if let Some(cause) = &mut evidence.failure {
                    cause.reason = scrub(std::mem::take(&mut cause.reason));
                }
            }
            let mut outcome = outcome
                .or_else(|| termination.as_ref().and_then(|t| t.failure.clone()))
                .unwrap_or_else(|| TurnOutcome::classify(adapter, message));
            outcome.reason = scrub(outcome.reason);
            AnswerStatus::Failed {
                outcome,
                termination,
            }
        };
        if let Some(error) = owned.structured_output_records.terminal_outcome(run, &id) {
            answer.status = failed(&error.message, error.outcome, error.termination);
        } else if finished {
            answer.status = AnswerStatus::Complete;
        }
        if !jobs.is_empty() && self.turn_holds_call_words(room, agent, prompt) {
            return answer;
        }
        // Accounting or session persistence can fail before the writer sees
        // the chunks. Only keep plain answers, using the normal protection.
        for job in jobs {
            use crate::provider::ProviderOutputPromptIdentity;
            let polled = match &job.prompt_identity {
                ProviderOutputPromptIdentity::Captured(id) => Some(id.clone()),
                ProviderOutputPromptIdentity::InFlightPoll => {
                    owned.structured_output_records.in_flight_prompt_id(run)
                }
            };
            if job.provider_run_id != run || polled != id {
                continue;
            }
            let Ok(Some(batch)) = &job.result else {
                continue;
            };
            if let Some(message) = &batch.terminal_failure {
                let message = owned.scrub_room_provider_diagnostic(room, message.clone());
                let message =
                    super::structured_provider_output_runtime::provider_error_message(&message)
                        .unwrap_or(message);
                let termination = batch.explicit_provider_error.then(|| {
                    ProviderRunTermination::explicit_provider_error(
                        adapter,
                        &message,
                        crate::session::unix_epoch_ms(),
                    )
                });
                answer.status = failed(&message, batch.turn_outcome.clone(), termination);
            } else if batch.prompt_completed
                && !batch.explicit_provider_error
                && !matches!(answer.status, AnswerStatus::Failed { .. })
            {
                answer.status = AnswerStatus::Complete;
            }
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
        if matches!(record.status, AnswerStatus::Stopped)
            || prompt.status() == crate::session::PromptStatus::Cancelling
        {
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
        match record.status {
            AnswerStatus::Complete => {
                self.complete_local_prompt_of_run(room, agent, Some(run), Some(prompt.id()))
                    .await?;
            }
            AnswerStatus::Failed {
                outcome,
                termination,
            } => {
                // A restart has no running provider to retire or substitute.
                // Persist the same failed ending without sending the prompt again.
                let notice = outcome.notice();
                let ending = super::prompt_cancellation_owned_state::TurnEnding {
                    provider_run_id: Some(run.to_owned()),
                    failure: Some(outcome),
                    step_failure: Some(notice.clone()),
                    provider_termination: termination,
                    ..Default::default()
                };
                owned.end_turn(
                    room,
                    agent,
                    Some(prompt.id()),
                    crate::runtime::prompt_state::TurnTake::Any,
                    ending,
                )?;
                owned
                    .agent_store
                    .set_agent_state(agent, crate::agent::AgentState::Error)?;
                owned.block_failed_prompt_task(room, agent, prompt, Some(run), &notice)?;
            }
            AnswerStatus::Incomplete | AnswerStatus::Stopped => return Ok(false),
        }
        self.recover_queue_head_after_restart(room, agent)?;
        Ok(true)
    }
}

impl Recovery {
    pub(super) fn from_events(
        events: &[crate::history::HistoryEvent],
        run: &str,
        prompt: &str,
    ) -> Self {
        let entries = events
            .iter()
            .filter(|event| {
                event.provider_run_id.as_deref() == Some(run)
                    && event.prompt_id.as_deref() == Some(prompt)
            })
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

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    pub async fn check_late_poll_for_test(
        &self,
        room: &str,
        agent: &str,
        run: &str,
        prompt: &crate::session::PromptQueueItem,
    ) {
        let late = FinishedProviderOutputPollJob {
            provider_run_id: run.to_owned(),
            prompt_identity: crate::provider::ProviderOutputPromptIdentity::Captured(
                "old-prompt".into(),
            ),
            result: Ok(Some(crate::provider::ProviderPromptSignalBatch {
                prompt_completed: true,
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"old reply".to_vec(),
                }],
                ..Default::default()
            })),
            publication: None,
            settlement_retry_attempt: 0,
        };
        let provider = self.owned.provider_store.get_run(run).unwrap();
        let recovered = self.pending_answer(
            room,
            agent,
            &provider,
            Some(prompt),
            std::slice::from_ref(&late),
            false,
        );
        assert!(
            recovered.entries.is_empty() && !recovered.settled(),
            "saved a previous prompt's reply"
        );
        assert!(
            !self
                .defer_for_storage(room, run, Some("old-prompt"), vec![late], false)
                .await
        );
        let storage = &self.owned.provider_storage_waits;
        assert!(
            storage
                .records
                .get(&turn_key(room, agent, prompt.id()))
                .is_none(),
            "a stale poll left an interruption marker on the replacement turn"
        );
        assert!(storage.waiting_since(run, prompt.id()).is_none());
        let current = FinishedProviderOutputPollJob {
            provider_run_id: run.to_owned(),
            prompt_identity: crate::provider::ProviderOutputPromptIdentity::Captured(
                prompt.id().to_owned(),
            ),
            result: Ok(Some(crate::provider::ProviderPromptSignalBatch {
                prompt_completed: true,
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: None,
                    bytes: b"replacement reply".to_vec(),
                }],
                ..Default::default()
            })),
            publication: None,
            settlement_retry_attempt: 0,
        };
        assert!(
            self.defer_for_storage(room, run, Some(prompt.id()), vec![current], true)
                .await
        );
        let saved = storage
            .records
            .get(&turn_key(room, agent, prompt.id()))
            .expect("replacement prompt must save its recovery record after a stale wait");
        assert!(saved.settled());
        assert!(
            storage
                .waiting_since(run, prompt.id())
                .is_some_and(|(_, saved)| saved),
            "replacement prompt must surface disk-full wait after a stale wait"
        );
        assert!(
            !storage.cancel(run, "old-prompt"),
            "old prompt must not cancel the replacement prompt's wait"
        );
        assert!(
            storage.cancel(run, prompt.id()),
            "Stop must cancel the replacement prompt after a stale wait"
        );
        assert!(
            storage
                .records
                .get(&turn_key(room, agent, prompt.id()))
                .is_some_and(|record| record.stopped()),
            "Stop must write the stopped marker for the replacement prompt"
        );
    }

    pub fn fill_stale_answer_slots_for_test(&self) {
        for i in 1..SLOTS {
            assert!(self
                .owned
                .provider_storage_waits
                .records
                .write([i as u8; 32], Some(&Recovery::default())));
        }
    }

    pub fn assert_stale_answer_slots_reclaimed_for_test(&self) {
        for i in 1..SLOTS {
            assert!(
                self.owned
                    .provider_storage_waits
                    .records
                    .get(&[i as u8; 32])
                    .is_none(),
                "slot from a finished turn still occupied"
            );
        }
    }
}

#[cfg(test)]
impl RestartRecords {
    pub(super) fn stall_writes(&self) -> impl Drop + '_ {
        self.0.lock().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row2628_reserve_keeps_records_when_padding_is_spent_and_reuses_cleared_slots() {
        let temp = crate::test_support::TestTempDir::new("disk-full-reserve");
        let path = temp.path().join("state.db");
        let mut slots = Slots::open(&path).unwrap();
        let reply = Recovery {
            status: AnswerStatus::Complete,
            first_sequence: 5,
            ..Recovery::default()
        };
        for i in 1..=SLOTS {
            assert!(slots.put([i as u8; 32], Some(&reply)).unwrap());
        }
        let other = [9; 32];
        assert!(!slots.put(other, Some(&reply)).unwrap());
        slots.file.set_len(RECORD_BYTES as u64).unwrap();
        drop(slots);
        let mut slots = Slots::open(&path).unwrap();
        assert_eq!(slots.file.metadata().unwrap().len(), RESERVE as u64);
        assert!(slots.read(&[1; 32]).unwrap().settled());
        assert!(slots.put([1; 32], None).unwrap());
        assert!(slots.put(other, Some(&reply)).unwrap());
        assert!(slots.read(&[1; 32]).is_none());
        assert_eq!(slots.read(&other).unwrap().first_sequence, 5);
        // A torn payload must never appear to be a completed turn.
        slots.file.seek(SeekFrom::Start(HEADER as u64)).unwrap();
        slots.file.write_all(b"!").unwrap();
        assert!(!slots.read(&other).unwrap().settled());
        assert!(slots.read(&[2; 32]).unwrap().settled());
    }

    #[test]
    fn row2628_oversized_answer_leaves_an_interruption_marker() {
        let temp = crate::test_support::TestTempDir::new("disk-full-limit");
        let mut slots = Slots::open(&temp.path().join("state.db")).unwrap();
        let key = turn_key("room", "agent", "prompt");
        let answer = SessionHistoryEntry::provider_output(
            "room",
            "run",
            Some("agent"),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            None,
            "a".repeat(SLOT),
        );
        let reply = Recovery {
            status: AnswerStatus::Complete,
            entries: vec![answer],
            ..Recovery::default()
        };
        assert!(!slots.put(key, Some(&reply)).unwrap());
        let marker = slots.read(&key).unwrap();
        assert!(!marker.settled());
        assert!(marker.entries.is_empty());
    }
}
