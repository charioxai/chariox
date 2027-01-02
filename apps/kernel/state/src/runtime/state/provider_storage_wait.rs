// SPDX-License-Identifier: AGPL-3.0-only

//! A full disk is a wait on the writer, not a new provider poll. The run lane
//! keeps its original publication claims until it can publish, or Stop wins.
use super::*;
use crate::durable_state::storage_full::DurableWriterCondition;
use crate::provider::FinishedProviderOutputPollJob;
use std::sync::{Mutex as StdMutex, PoisonError};
use tokio::time::Instant;

use super::provider_storage_recovery::{turn_key, RestartRecords};
pub(super) struct ProviderStorageWaits {
    runs: StdMutex<BTreeMap<String, Wait>>,
    pub(super) records: RestartRecords,
    pub(super) recovering: StdMutex<BTreeMap<[u8; 32], (u64, bool)>>,
}

struct Wait {
    key: Option<[u8; 32]>,
    saved: bool,
    prompt_id: Option<String>,
    jobs: Vec<FinishedProviderOutputPollJob>,
    since_ms: u64,
    after: Instant,
    delay: Duration,
    cancelled: bool,
}

impl ProviderStorageWaits {
    pub(super) fn open(database: &std::path::Path) -> Self {
        Self {
            runs: StdMutex::default(),
            records: RestartRecords::open(database),
            recovering: StdMutex::default(),
        }
    }
    pub(super) fn waiting_since(&self, run: &str, prompt: &str) -> Option<(u64, bool)> {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(run)
            .filter(|wait| !wait.cancelled && wait.prompt_id.as_deref() == Some(prompt))
            .map(|wait| (wait.since_ms, wait.saved))
    }

    pub(super) fn clear(&self, run: &str) -> bool {
        let removed = self
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(run);
        if let Some(key) = removed.as_ref().and_then(|w| w.key) {
            self.records.write(key, None);
        }
        removed.is_some()
    }

    pub(super) fn cancel(&self, run: &str, prompt: &str) -> bool {
        let mut waits = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(wait) = waits
            .get_mut(run)
            .filter(|w| w.prompt_id.as_deref() == Some(prompt))
        else {
            return false;
        };
        let key = wait.key;
        let jobs = std::mem::take(&mut wait.jobs);
        wait.cancelled = true;
        wait.after = Instant::now();
        drop(waits);
        drop(jobs);
        if let Some(key) = key {
            self.records.stop_if(key, || {
                self.runs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(run)
                    .is_some_and(|wait| wait.cancelled && wait.key == Some(key))
            });
        }
        true
    }

    pub(super) fn ready_runs(
        &self,
        ready: &mut BTreeSet<String>,
        condition: DurableWriterCondition,
    ) {
        let now = Instant::now();
        for (run, wait) in self
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            if condition == DurableWriterCondition::Writable && wait.after <= now {
                ready.insert(run.clone());
            } else {
                ready.remove(run);
            }
        }
    }

    pub(super) fn resume(
        &self,
        run: &str,
        condition: DurableWriterCondition,
    ) -> Option<Vec<FinishedProviderOutputPollJob>> {
        let mut waits = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(wait) = waits.get_mut(run) else {
            return Some(Vec::new());
        };
        if condition != DurableWriterCondition::Writable || wait.after > Instant::now() {
            return None;
        }
        Some(std::mem::take(&mut wait.jobs))
    }
}

impl KernelRuntimeState {
    pub(super) async fn defer_for_storage(
        &self,
        session_id: &str,
        run: &str,
        expected_prompt_id: Option<&str>,
        jobs: Vec<FinishedProviderOutputPollJob>,
        finished: bool,
    ) -> bool {
        let owned = &self.owned;
        let provider = owned.provider_store.get_run(run).ok();
        let agent = provider.as_ref().and_then(|r| r.agent_instance_id());
        // The run can already belong to a replacement turn after an awaited
        // write. Keep the retry lane, but never give that turn a restart marker
        // or a completion based on the previous prompt.
        let current_prompt = || {
            agent.and_then(|id| {
                owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&owned.session_store.get_session(session_id).ok()?, id)
            })
        };
        let prompt = current_prompt().filter(|p| Some(p.id()) == expected_prompt_id);
        let prompt_id = prompt.as_ref().map(|p| p.id().to_owned());
        let storage = &owned.provider_storage_waits;
        let key = agent
            .zip(prompt_id.as_deref())
            .map(|(agent, id)| turn_key(session_id, agent, id));
        // A late poll can reserve the retry lane without owning a turn.
        // The first refusal for the current turn must still arm recovery and Stop.
        let (first, retired) = {
            let mut waits = storage.runs.lock().unwrap_or_else(PoisonError::into_inner);
            let retired = if key.is_some() && waits.get(run).is_some_and(|w| w.key != key) {
                waits.remove(run)
            } else {
                None
            };
            let first = !waits.contains_key(run);
            let wait = waits.entry(run.to_owned()).or_insert_with(|| Wait {
                key,
                saved: false,
                prompt_id,
                jobs: Vec::new(),
                since_ms: crate::session::unix_epoch_ms(),
                after: Instant::now(),
                delay: Duration::from_secs(1),
                cancelled: false,
            });
            // The durable writer probes its own volume. A separately full history
            // volume has no such signal, so back off its probes to once a minute.
            wait.after = Instant::now() + wait.delay;
            wait.delay = (wait.delay * 2).min(Duration::from_secs(60));
            (first, retired)
        };
        let retired_key = retired.and_then(|wait| wait.key);
        let pending = if first {
            agent
                .zip(provider.as_ref())
                .zip(key)
                .map(|((agent, provider), key)| {
                    (
                        key,
                        self.pending_answer(
                            session_id,
                            agent,
                            provider,
                            prompt.as_ref(),
                            &jobs,
                            finished,
                        ),
                    )
                })
        } else {
            None
        };
        {
            let mut waits = storage.runs.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(wait) = waits
                .get_mut(run)
                .filter(|w| !w.cancelled && (key.is_none() || w.key == key))
            {
                wait.jobs.extend(jobs);
            }
        }
        if let Some((key, record)) = pending {
            let storage = storage.clone();
            let run = run.to_owned();
            // The record lock orders this write with Stop and clear. Never
            // hold the shared activity map across file I/O or a blocking join.
            if let Err(error) = tokio::task::spawn_blocking(move || {
                if let Some(old) = retired_key {
                    storage.records.write(old, None);
                }
                let current = |w: &Wait| !w.cancelled && w.key == Some(key);
                let saved = storage.records.write_if(key, Some(&record), || {
                    storage
                        .runs
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&run)
                        .is_some_and(current)
                }) && record.settled();
                if let Some(wait) = storage
                    .runs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_mut(&run)
                    .filter(|w| current(w))
                {
                    wait.saved = saved;
                }
            })
            .await
            {
                tracing::warn!(%error, "could not save pending answer");
            }
        }
        if first {
            owned.publish_storage_wait_change(session_id);
        }
        key.is_some() && current_prompt().is_some_and(|p| Some(p.id()) == expected_prompt_id)
    }
}

impl KernelRuntimeOwnedState {
    pub(super) fn restart_storage_blocked(&self) -> bool {
        self.durable_state_store.writer_condition() != DurableWriterCondition::Writable
            || self
                .durable_state_store
                .path()
                .parent()
                .and_then(|dir| fs2::available_space(dir).ok())
                .is_some_and(|available| {
                    available < crate::durable_state::storage_full::startup::RESUME_BYTES
                })
    }

    pub(super) fn publish_storage_wait_change(&self, session_id: &str) {
        self.session_projection
            .record_session_activity_change(session_id);
        self.runtime_projection_changes.record_change();
        self.terminal_stream
            .notify_terminal_projection_change(session_id);
    }

    pub(super) fn clear_storage_wait(&self, session_id: &str, run: &str) {
        if self.provider_storage_waits.clear(run) {
            self.publish_storage_wait_change(session_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row2628_stop_does_not_block_activity_while_saving_to_disk() {
        let temp = crate::test_support::TestTempDir::new("disk-full-stop");
        let storage = ProviderStorageWaits::open(&temp.path().join("state.db"));
        storage.runs.lock().unwrap().insert(
            "run".into(),
            Wait {
                key: Some([1; 32]),
                saved: true,
                prompt_id: Some("prompt".into()),
                jobs: Vec::new(),
                since_ms: 1,
                after: Instant::now(),
                delay: Duration::from_secs(1),
                cancelled: false,
            },
        );
        std::thread::scope(|scope| {
            let stall = storage.records.stall_writes();
            let stop = scope.spawn(|| storage.cancel("run", "prompt"));
            let deadline = Instant::now() + Duration::from_secs(2);
            let visible = loop {
                if storage
                    .runs
                    .try_lock()
                    .is_ok_and(|runs| runs["run"].cancelled)
                {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            drop(stall);
            assert!(stop.join().unwrap());
            assert!(visible, "activity lock held while Stop waits for disk");
        });
    }
}
