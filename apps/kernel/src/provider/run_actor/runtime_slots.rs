use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::error::DaemonError;
use crate::provider::opencode_runtime::OpenCodeRuntimeState;
use crate::provider::{AntigravityRuntimeState, ClaudeRuntimeState, CodexRuntimeState};

pub(super) type AntigravityRuntimeSlot = Arc<Mutex<Option<AntigravityRuntimeState>>>;
pub(super) type ClaudeRuntimeSlot = Arc<Mutex<Option<ClaudeRuntimeState>>>;
pub(super) type CodexRuntimeSlot = Arc<Mutex<Option<CodexRuntimeState>>>;
pub(super) type OpenCodeRuntimeSlot = Arc<Mutex<Option<OpenCodeRuntimeState>>>;

struct RetiringClaudeRuntime {
    process: crate::provider::claude_runtime::ClaudeRuntimeProcess,
    // Keep the old I/O slot alive until its exact child and descendants exit.
    slot: Option<ClaudeRuntimeSlot>,
    #[cfg(test)]
    lease_observed: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    lease_outcome: std::sync::atomic::AtomicU8,
}

#[derive(Clone, Default)]
pub(super) struct ProviderRunRuntimeRegistry {
    antigravity_runs: Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    pub(super) finished_output_polls:
        Arc<Mutex<Vec<super::finished_jobs::FinishedProviderOutputPollJob>>>,
    pub(super) output_publications: super::finished_jobs::OutputPublications,
    claude_runs: Arc<Mutex<BTreeMap<String, ClaudeRuntimeSlot>>>,
    claude_processes:
        Arc<Mutex<BTreeMap<String, crate::runtime::kernel_access::process::ProcessIdentitySlot>>>,
    claude_owned_processes:
        Arc<Mutex<BTreeMap<String, crate::provider::claude_runtime::ClaudeRuntimeProcess>>>,
    retiring_claude_runs: Arc<Mutex<BTreeMap<String, Vec<Arc<RetiringClaudeRuntime>>>>>,
    codex_runs: Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    opencode_runs: Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    cleared_runs: Arc<Mutex<BTreeSet<String>>>,
    assessment_outputs: Arc<Mutex<BTreeMap<String, crate::provider::ProviderPromptSignalBatch>>>,
    #[cfg(test)]
    clear_handoff_probe: Arc<Mutex<Option<ClearHandoffProbe>>>,
    #[cfg(test)]
    pub(super) submit_probes: super::submit_probe::SubmitProbes,
}

#[cfg(test)]
type ClearHandoffProbe = (
    std::sync::mpsc::SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
);

impl ProviderRunRuntimeRegistry {
    pub(super) fn store_assessment_output(
        &self,
        run_id: &str,
        output: crate::provider::ProviderPromptSignalBatch,
    ) {
        let cleared = self
            .cleared_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !cleared.contains(run_id) {
            self.assessment_outputs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(run_id.into(), output);
        }
    }

    pub(super) fn take_assessment_output(
        &self,
        run_id: &str,
    ) -> Option<crate::provider::ProviderPromptSignalBatch> {
        self.assessment_outputs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id)
    }
    pub(super) fn insert_claude_runtime(&self, run_id: String, state: ClaudeRuntimeState) {
        self.retire_claude_runtime(&run_id);
        self.clear_tombstone(&run_id);
        self.claude_owned_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.clone(), state.owned_process());
        self.claude_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.clone(), state.process_identity_slot());
        self.claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub(super) fn insert_codex_runtime(&self, run_id: String, state: CodexRuntimeState) {
        self.clear_tombstone(&run_id);
        self.codex_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub(super) fn insert_opencode_runtime(&self, run_id: String, state: OpenCodeRuntimeState) {
        self.clear_tombstone(&run_id);
        self.opencode_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub(super) fn insert_antigravity_runtime(
        &self,
        run_id: String,
        state: AntigravityRuntimeState,
    ) {
        self.clear_tombstone(&run_id);
        self.antigravity_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub(super) fn state_bound(&self, run_id: &str) -> bool {
        if self
            .antigravity_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .is_some_and(|slot| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            })
        {
            return true;
        }
        if self
            .claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .is_some_and(|slot| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            })
        {
            return true;
        }
        if self
            .codex_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .is_some_and(|slot| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            })
        {
            return true;
        }
        self.opencode_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .is_some_and(|slot| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            })
    }

    pub(super) fn clear_runtime(&self, run_id: &str, stop_opencode: bool) {
        self.cleared_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string());
        #[cfg(test)]
        if let Some((entered, release)) = self.clear_handoff_probe.lock().unwrap().take() {
            entered
                .send(())
                .expect("handoff observer remains connected");
            release
                .recv()
                .expect("handoff observer releases clear on success or unwind");
        }
        self.clear_runtime_state(run_id, stop_opencode);
    }

    pub(super) fn claude_process_identities(
        &self,
    ) -> Vec<(
        String,
        crate::runtime::kernel_access::process::ProcessIdentity,
    )> {
        self.claude_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|(id, slot)| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .map(|identity| (id.clone(), identity))
            })
            .collect()
    }

    pub(super) fn claude_owned_process(
        &self,
        run_id: &str,
    ) -> Option<crate::provider::claude_runtime::ClaudeRuntimeProcess> {
        self.claude_owned_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned()
    }

    pub(super) fn claude_owned_processes(
        &self,
        run_id: &str,
    ) -> Vec<crate::provider::claude_runtime::ClaudeRuntimeProcess> {
        let mut processes: Vec<_> = self.claude_owned_process(run_id).into_iter().collect();
        if let Some(retiring) = self
            .retiring_claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
        {
            processes.extend(retiring.iter().map(|record| record.process.clone()));
        }
        processes
    }

    fn retire_claude_runtime(&self, run_id: &str) {
        let process = self
            .claude_owned_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        self.claude_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        let slot = self
            .claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        let Some(process) = process else {
            return;
        };
        process.begin_retirement();
        let record = Arc::new(RetiringClaudeRuntime {
            process,
            slot,
            #[cfg(test)]
            lease_observed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            lease_outcome: std::sync::atomic::AtomicU8::new(0),
        });
        self.retiring_claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(run_id.to_string())
            .or_default()
            .push(record.clone());
        let retiring = self.retiring_claude_runs.clone();
        let finished_output_polls = self.finished_output_polls.clone();
        let publications = self.output_publications.clone();
        let run_id = run_id.to_string();
        super::worker::provider_actor_runtime().spawn(async move {
            let mut reported = false;
            loop {
                let retired = record.clone();
                let output_run_id = run_id.clone();
                let finished = finished_output_polls.clone();
                let publications = publications.clone();
                let result = tokio::task::spawn_blocking(move || {
                    retired.process.settle_prompt_abort(true)?;
                    if let Some(slot) = &retired.slot {
                        let state = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                    #[cfg(test)]
                    retired.lease_observed.store(state.is_none(), std::sync::atomic::Ordering::Release);
                        let Some(mut state) = state else {
                        return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock,
                            "the retiring Claude actor still owns its receiver"));
                    };
                    if let Some(prompt_id) = retired.process.prompt_abort_context() {
                            let output = crate::provider::claude_runtime::drain_retired_claude_output(
                                &output_run_id, &mut state,
                            ).map_err(|error| std::io::Error::other(error.to_string()))?;
                            for batch in output {
                                super::finished_jobs::push_finished_output_poll(&finished, &publications,
                                    super::finished_jobs::FinishedProviderOutputPollJob {
                                        prompt_identity: super::finished_jobs::ProviderOutputPromptIdentity::Captured(prompt_id.clone()),
                                        provider_run_id: output_run_id.clone(), result: Ok(Some(batch)),
                                        publication: None, settlement_retry_attempt: 0,
                                    });
                            }
                        } else { drop(state); }
                    }
                    Ok::<(), std::io::Error>(())
                }).await;
                #[cfg(test)]
                if record.lease_observed.load(std::sync::atomic::Ordering::Acquire) {
                    record.lease_outcome.store(if matches!(&result, Ok(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock) { 1 } else { 2 }, std::sync::atomic::Ordering::Release);
                }
                match result {
                    Ok(Ok(_)) => break,
                    failure if !reported => {
                        crate::logging::warn_with_fields("daemon.provider", "Claude runtime retirement is pending",
                            serde_json::json!({"provider_run_id":run_id,"error":format!("{failure:?}")}));
                        reported = true;
                    }
                    _ => {}
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            // Register every final batch's publication before this generation stops
            // counting as a pending reader. A finisher cannot miss the handoff.
            let mut records = retiring.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(generations) = records.get_mut(&run_id) {
                generations.retain(|other| !Arc::ptr_eq(other, &record));
                if generations.is_empty() { records.remove(&run_id); }
            }
        });
    }

    /// The next program owns this child now. Ordinary clear must not retire it.
    pub(super) fn release_handed_over_claude(&self, run_id: &str) {
        self.claude_owned_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        self.claude_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
    }

    pub(super) fn clear_runtime_state(&self, run_id: &str, stop_opencode: bool) {
        self.take_assessment_output(run_id);
        self.retire_claude_runtime(run_id);
        clear_runtime_state(
            &self.antigravity_runs,
            &self.codex_runs,
            &self.opencode_runs,
            run_id,
            stop_opencode,
        );
    }

    /// What a terminated Claude run still owes the history (see `take_closing_compaction_chunks`).
    pub(super) fn take_claude_closing_chunks(
        &self,
        run_id: &str,
    ) -> Vec<crate::provider::ProviderPromptChunk> {
        let Ok(slot) = claude_slot(&self.claude_runs, run_id) else {
            return Vec::new();
        };
        let mut guard = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_mut()
            .map(|state| {
                crate::provider::claude_runtime::take_closing_compaction_chunks(run_id, state)
            })
            .unwrap_or_default()
    }

    pub(super) fn take_cancelled_claude_output(
        &self,
        run_id: &str,
    ) -> Result<Vec<crate::provider::ProviderPromptSignalBatch>, DaemonError> {
        let retiring = self
            .retiring_claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if retiring
            .get(run_id)
            .is_some_and(|records| !records.is_empty())
        {
            return Err(DaemonError::PtyCleanup {
                provider_run_id: run_id.into(),
                message: "cancelled Claude readers have not handed off their final output".into(),
            });
        }
        let Ok(slot) = claude_slot(&self.claude_runs, run_id) else {
            return Ok(Vec::new());
        };
        let mut state = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(state) = state.as_mut() else {
            return Err(DaemonError::PtyCleanup {
                provider_run_id: run_id.into(),
                message: "cancelled Claude actor output is still leased".into(),
            });
        };
        Ok(crate::provider::claude_runtime::take_cancelled_claude_output(state))
    }

    pub(super) fn take_claude_runtime(
        &self,
        run_id: &str,
    ) -> Result<(ClaudeRuntimeSlot, ClaudeRuntimeState), DaemonError> {
        take_claude_runtime(&self.claude_runs, run_id)
    }

    pub(super) fn take_codex_runtime(
        &self,
        run_id: &str,
    ) -> Result<(CodexRuntimeSlot, CodexRuntimeState), DaemonError> {
        take_codex_runtime(&self.codex_runs, run_id)
    }

    pub(super) fn take_opencode_runtime(
        &self,
        run_id: &str,
    ) -> Result<(OpenCodeRuntimeSlot, OpenCodeRuntimeState), DaemonError> {
        take_opencode_runtime(&self.opencode_runs, run_id)
    }

    pub(super) fn take_antigravity_runtime(
        &self,
        run_id: &str,
    ) -> Result<(AntigravityRuntimeSlot, AntigravityRuntimeState), DaemonError> {
        take_antigravity_runtime(&self.antigravity_runs, run_id)
    }

    pub(super) fn opencode_slot(&self, run_id: &str) -> Result<OpenCodeRuntimeSlot, DaemonError> {
        opencode_slot(&self.opencode_runs, run_id)
    }

    /// Claude runs whose process ended while idle, each with whether it ended
    /// before it took any turn. A run a command holds now is not idle: that
    /// command sees the exit itself.
    pub(super) fn claude_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<(String, bool)> {
        let slots = self
            .claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(run_id, _)| only.is_none_or(|only| only == run_id.as_str()))
            .map(|(run_id, slot)| (run_id.clone(), slot.clone()))
            .collect::<Vec<_>>();
        slots
            .into_iter()
            .filter_map(|(run_id, slot)| {
                let mut slot = slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let state = slot.as_mut()?;
                crate::provider::claude_runtime::claude_runtime_child_exited(state)
                    .then(|| (run_id, state.took_no_turn()))
            })
            .collect()
    }

    /// Whether `run_id` currently owns an unparked Claude runtime process slot.
    pub(super) fn claude_run_has_live_unparked_process(&self, run_id: &str) -> bool {
        let slot = self
            .claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned();
        let Some(slot) = slot else {
            return false;
        };
        let slot = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.as_ref()
            .is_some_and(|state| !state.is_process_parked())
    }

    /// Stops an idle Claude CLI child while retaining its runtime state for
    /// seamless `--resume` on the next prompt. Returns `false` if leased or busy.
    pub(super) fn park_idle_claude_process(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> bool {
        let slot = self
            .claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run.id())
            .cloned();
        let Some(slot) = slot else {
            return false;
        };
        let mut slot = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(state) = slot.as_mut() else {
            return false;
        };
        crate::provider::claude_runtime::park_idle_claude_process(run, state)
    }

    pub(super) fn runtime_slot_missing_or_empty_claude(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_claude(&self.claude_runs, run_id)
    }

    pub(super) fn runtime_slot_missing_or_empty_codex(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_codex(&self.codex_runs, run_id)
    }

    pub(super) fn runtime_slot_missing_or_empty_opencode(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_opencode(&self.opencode_runs, run_id)
    }

    pub(super) fn runtime_slot_missing_or_empty_antigravity(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_antigravity(&self.antigravity_runs, run_id)
    }

    pub(super) fn restore_claude_runtime_if_live(
        &self,
        _run_id: &str,
        slot: &ClaudeRuntimeSlot,
        state: ClaudeRuntimeState,
    ) {
        // Return the unique lease to its exact generation, never a live lookup.
        // Removal already owns this Arc while retirement registration is pending;
        // a replacement has another Arc and cannot receive this state.
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
    }

    pub(super) fn restore_codex_runtime_if_live(
        &self,
        run_id: &str,
        slot: &CodexRuntimeSlot,
        state: CodexRuntimeState,
    ) {
        restore_codex_runtime_if_live(&self.codex_runs, &self.cleared_runs, run_id, slot, state);
    }

    pub(super) fn restore_opencode_runtime_if_live(
        &self,
        run_id: &str,
        slot: &OpenCodeRuntimeSlot,
        state: OpenCodeRuntimeState,
    ) {
        restore_opencode_runtime_if_live(
            &self.opencode_runs,
            &self.cleared_runs,
            run_id,
            slot,
            state,
        );
    }

    pub(super) fn restore_antigravity_runtime_if_live(
        &self,
        run_id: &str,
        slot: &AntigravityRuntimeSlot,
        state: AntigravityRuntimeState,
    ) {
        restore_antigravity_runtime_if_live(
            &self.antigravity_runs,
            &self.cleared_runs,
            run_id,
            slot,
            state,
        );
    }

    /// Runs a command holds right now, so a hot reload cannot hand their turns
    /// over yet: a command takes the runtime out of its slot while it works and
    /// puts it back when done.
    pub(super) fn busy_runs(&self) -> Vec<String> {
        let mut runs = busy_slot_runs(&self.claude_runs);
        runs.extend(busy_slot_runs(&self.codex_runs));
        runs.extend(busy_slot_runs(&self.antigravity_runs));
        runs.extend(busy_slot_runs(&self.opencode_runs));
        runs
    }

    fn clear_tombstone(&self, run_id: &str) {
        self.cleared_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
    }
}

/// A slot with no runtime in it, or locked by a command, is not at a safe
/// point. A poisoned slot with its runtime is.
#[allow(
    clippy::type_complexity,
    reason = "Keep the explicit runs state or return type at the existing boundary"
)]
fn busy_slot_runs<T>(runs: &Mutex<BTreeMap<String, Arc<Mutex<Option<T>>>>>) -> Vec<String> {
    let slots = runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|(run_id, slot)| (run_id.clone(), Arc::clone(slot)))
        .collect::<Vec<_>>();
    slots
        .into_iter()
        .filter(|(_, slot)| match slot.try_lock() {
            Ok(state) => state.is_none(),
            Err(std::sync::TryLockError::Poisoned(state)) => state.into_inner().is_none(),
            Err(std::sync::TryLockError::WouldBlock) => true,
        })
        .map(|(run_id, _)| run_id)
        .collect()
}

fn claude_slot(
    claude_runs: &Arc<Mutex<BTreeMap<String, ClaudeRuntimeSlot>>>,
    run_id: &str,
) -> Result<ClaudeRuntimeSlot, DaemonError> {
    claude_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(run_id)
        .cloned()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "claude_session_missing",
            message: "no Claude Code session is bound to this provider run".to_string(),
        })
}

fn codex_slot(
    codex_runs: &Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    run_id: &str,
) -> Result<CodexRuntimeSlot, DaemonError> {
    codex_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(run_id)
        .cloned()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "codex_thread_missing",
            message: "no Codex thread is bound to this provider run".to_string(),
        })
}

pub(super) fn opencode_slot(
    opencode_runs: &Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    run_id: &str,
) -> Result<OpenCodeRuntimeSlot, DaemonError> {
    opencode_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(run_id)
        .cloned()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "opencode_session_missing",
            message: "no OpenCode session is bound to this provider run".to_string(),
        })
}

pub(super) fn take_claude_runtime(
    claude_runs: &Arc<Mutex<BTreeMap<String, ClaudeRuntimeSlot>>>,
    run_id: &str,
) -> Result<(ClaudeRuntimeSlot, ClaudeRuntimeState), DaemonError> {
    let slot = claude_slot(claude_runs, run_id)?;
    let state = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "claude_session_missing",
            message: "no Claude Code session is bound to this provider run".to_string(),
        })?;
    Ok((slot, state))
}

pub(super) fn take_codex_runtime(
    codex_runs: &Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    run_id: &str,
) -> Result<(CodexRuntimeSlot, CodexRuntimeState), DaemonError> {
    let slot = codex_slot(codex_runs, run_id)?;
    let state = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "codex_thread_missing",
            message: "no Codex thread is bound to this provider run".to_string(),
        })?;
    Ok((slot, state))
}

pub(super) fn take_opencode_runtime(
    opencode_runs: &Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    run_id: &str,
) -> Result<(OpenCodeRuntimeSlot, OpenCodeRuntimeState), DaemonError> {
    let slot = opencode_slot(opencode_runs, run_id)?;
    let state = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "opencode_session_missing",
            message: "no OpenCode session is bound to this provider run".to_string(),
        })?;
    Ok((slot, state))
}

pub(super) fn runtime_slot_missing_or_empty_claude(
    claude_runs: &Arc<Mutex<BTreeMap<String, ClaudeRuntimeSlot>>>,
    run_id: &str,
) -> bool {
    match claude_slot(claude_runs, run_id) {
        Ok(slot) => slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none(),
        Err(_) => true,
    }
}

pub(super) fn runtime_slot_missing_or_empty_codex(
    codex_runs: &Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    run_id: &str,
) -> bool {
    match codex_slot(codex_runs, run_id) {
        Ok(slot) => slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none(),
        Err(_) => true,
    }
}

pub(super) fn runtime_slot_missing_or_empty_opencode(
    opencode_runs: &Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    run_id: &str,
) -> bool {
    match opencode_slot(opencode_runs, run_id) {
        Ok(slot) => slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none(),
        Err(_) => true,
    }
}

pub(super) fn restore_codex_runtime_if_live(
    codex_runs: &Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    cleared_runs: &Arc<Mutex<BTreeSet<String>>>,
    run_id: &str,
    slot: &CodexRuntimeSlot,
    state: CodexRuntimeState,
) {
    if runtime_should_restore(cleared_runs, codex_runs, run_id, slot) {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
    }
}

pub(super) fn restore_opencode_runtime_if_live(
    opencode_runs: &Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    cleared_runs: &Arc<Mutex<BTreeSet<String>>>,
    run_id: &str,
    slot: &OpenCodeRuntimeSlot,
    state: OpenCodeRuntimeState,
) {
    if runtime_should_restore(cleared_runs, opencode_runs, run_id, slot) {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
    } else {
        state.stop();
    }
}

fn antigravity_slot(
    antigravity_runs: &Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    run_id: &str,
) -> Result<AntigravityRuntimeSlot, DaemonError> {
    antigravity_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(run_id)
        .cloned()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "antigravity_session_missing",
            message: "no Antigravity session is bound to this provider run".to_string(),
        })
}

pub(super) fn take_antigravity_runtime(
    antigravity_runs: &Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    run_id: &str,
) -> Result<(AntigravityRuntimeSlot, AntigravityRuntimeState), DaemonError> {
    let slot = antigravity_slot(antigravity_runs, run_id)?;
    let state = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run_id.to_string(),
            operation: "antigravity_session_missing",
            message: "no Antigravity session is bound to this provider run".to_string(),
        })?;
    Ok((slot, state))
}

pub(super) fn runtime_slot_missing_or_empty_antigravity(
    antigravity_runs: &Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    run_id: &str,
) -> bool {
    match antigravity_slot(antigravity_runs, run_id) {
        Ok(slot) => slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none(),
        Err(_) => true,
    }
}

pub(super) fn restore_antigravity_runtime_if_live(
    antigravity_runs: &Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    cleared_runs: &Arc<Mutex<BTreeSet<String>>>,
    run_id: &str,
    slot: &AntigravityRuntimeSlot,
    state: AntigravityRuntimeState,
) {
    if runtime_should_restore(cleared_runs, antigravity_runs, run_id, slot) {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
    }
}

#[allow(
    clippy::type_complexity,
    reason = "Keep the explicit runtime_should_restore state or return type at the existing boundary"
)]
pub(super) fn runtime_should_restore<T>(
    cleared_runs: &Arc<Mutex<BTreeSet<String>>>,
    runs: &Arc<Mutex<BTreeMap<String, Arc<Mutex<Option<T>>>>>>,
    run_id: &str,
    slot: &Arc<Mutex<Option<T>>>,
) -> bool {
    if cleared_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(run_id)
    {
        return false;
    }
    runs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(run_id)
        .is_some_and(|current_slot| Arc::ptr_eq(current_slot, slot))
}

pub(super) fn clear_runtime_state(
    antigravity_runs: &Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    codex_runs: &Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    opencode_runs: &Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    run_id: &str,
    stop_opencode: bool,
) {
    if let Some(slot) = antigravity_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(run_id)
    {
        let _ = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
    if let Some(slot) = codex_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(run_id)
    {
        let _ = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
    if let Some(slot) = opencode_runs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(run_id)
    {
        let state = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(state) = state {
            if stop_opencode {
                state.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};

    use super::{runtime_should_restore, ProviderRunRuntimeRegistry};

    #[test]
    fn review971_assessment_output_is_one_shot_and_cannot_resurrect_cleared_run() {
        let registry = ProviderRunRuntimeRegistry::default();
        registry.store_assessment_output(
            "run",
            crate::provider::ProviderPromptSignalBatch {
                prompt_completed: true,
                ..Default::default()
            },
        );
        assert!(
            registry
                .take_assessment_output("run")
                .unwrap()
                .prompt_completed
        );
        assert!(registry.take_assessment_output("run").is_none());
        registry.store_assessment_output("run", Default::default());
        registry.clear_runtime("run", false);
        assert!(registry.take_assessment_output("run").is_none());
        registry.store_assessment_output("run", Default::default());
        assert!(registry.take_assessment_output("run").is_none());
    }

    #[test]
    fn a_run_whose_runtime_a_command_has_taken_or_holds_is_busy_and_a_resting_one_is_not() {
        let runs: Mutex<BTreeMap<String, Arc<Mutex<Option<i32>>>>> = Mutex::default();
        let resting = Arc::new(Mutex::new(Some(1)));
        let taken = Arc::new(Mutex::new(Some(2)));
        let locked = Arc::new(Mutex::new(Some(3)));
        for (id, slot) in [
            ("resting", &resting),
            ("taken", &taken),
            ("locked", &locked),
        ] {
            runs.lock()
                .unwrap()
                .insert(id.to_string(), Arc::clone(slot));
        }
        assert!(super::busy_slot_runs(&runs).is_empty());
        // A command takes the runtime out of its slot while it works.
        let state = taken.lock().unwrap().take();
        assert_eq!(super::busy_slot_runs(&runs), vec!["taken".to_string()]);
        let command = locked.lock().unwrap();
        let mut busy = super::busy_slot_runs(&runs);
        busy.sort();
        assert_eq!(busy, vec!["locked".to_string(), "taken".to_string()]);
        drop(command);
        *taken.lock().unwrap() = state;
        assert!(super::busy_slot_runs(&runs).is_empty());
    }

    #[test]
    fn a_poisoned_slot_with_its_runtime_is_not_busy() {
        let runs: Mutex<BTreeMap<String, Arc<Mutex<Option<i32>>>>> = Mutex::default();
        let slot = Arc::new(Mutex::new(Some(1)));
        runs.lock()
            .unwrap()
            .insert("run".to_string(), Arc::clone(&slot));
        let poisoning = Arc::clone(&slot);
        let _ = std::panic::catch_unwind(move || {
            let _guard = poisoning.lock().unwrap();
            panic!("poison");
        });
        assert!(super::busy_slot_runs(&runs).is_empty());
    }

    #[test]
    fn state_bound_recovers_from_a_poisoned_map_lock() {
        // A panic while holding a provider-run map lock must not cascade into
        // daemon-wide panics on every later registry access; the registry
        // recovers the poisoned guard instead of re-panicking.
        let registry = ProviderRunRuntimeRegistry::default();
        let claude_runs = Arc::clone(&registry.claude_runs);
        let poisoning = std::panic::catch_unwind(move || {
            let _guard = claude_runs
                .lock()
                .expect("fresh registry lock should not be poisoned");
            panic!("poison the claude runtime map lock");
        });
        assert!(poisoning.is_err());
        assert!(registry.claude_runs.is_poisoned());
        // Reads through the same registry must still succeed after poisoning.
        assert!(!registry.state_bound("missing-run"));
    }

    #[test]
    fn runtime_tombstone_rejects_stale_state_restore_after_cleanup() {
        let cleared_runs = Arc::new(Mutex::new(BTreeSet::new()));
        #[allow(
            clippy::type_complexity,
            reason = "Keep the explicit runs state or return type at the existing boundary"
        )]
        let runs: Arc<Mutex<BTreeMap<String, Arc<Mutex<Option<i32>>>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let slot = Arc::new(Mutex::new(None));
        runs.lock()
            .expect("runtime map should not be poisoned")
            .insert("run-1".to_string(), Arc::clone(&slot));

        assert!(runtime_should_restore(&cleared_runs, &runs, "run-1", &slot));

        cleared_runs
            .lock()
            .expect("cleared set should not be poisoned")
            .insert("run-1".to_string());
        runs.lock()
            .expect("runtime map should not be poisoned")
            .remove("run-1");

        assert!(!runtime_should_restore(
            &cleared_runs,
            &runs,
            "run-1",
            &slot
        ));
    }

    #[test]
    fn runtime_restore_drops_taken_state_after_cleanup_tombstone() {
        let cleared_runs = Arc::new(Mutex::new(BTreeSet::new()));
        #[allow(
            clippy::type_complexity,
            reason = "Keep the explicit runs state or return type at the existing boundary"
        )]
        let runs: Arc<Mutex<BTreeMap<String, Arc<Mutex<Option<i32>>>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let slot = Arc::new(Mutex::new(Some(7)));
        runs.lock()
            .expect("runtime map should not be poisoned")
            .insert("run-1".to_string(), Arc::clone(&slot));

        let taken_state = slot
            .lock()
            .expect("runtime slot should not be poisoned")
            .take()
            .expect("runtime state should be present");

        cleared_runs
            .lock()
            .expect("cleared set should not be poisoned")
            .insert("run-1".to_string());
        runs.lock()
            .expect("runtime map should not be poisoned")
            .remove("run-1");

        if runtime_should_restore(&cleared_runs, &runs, "run-1", &slot) {
            *slot.lock().expect("runtime slot should not be poisoned") = Some(taken_state);
        }

        assert!(!runs
            .lock()
            .expect("runtime map should not be poisoned")
            .contains_key("run-1"));
        assert!(slot
            .lock()
            .expect("runtime slot should not be poisoned")
            .is_none());
    }

    #[test]
    fn runtime_restore_rejects_old_slot_after_same_run_replacement() {
        let cleared_runs = Arc::new(Mutex::new(BTreeSet::new()));
        #[allow(
            clippy::type_complexity,
            reason = "Keep the explicit runs state or return type at the existing boundary"
        )]
        let runs: Arc<Mutex<BTreeMap<String, Arc<Mutex<Option<i32>>>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let old_slot = Arc::new(Mutex::new(Some(7)));
        runs.lock()
            .expect("runtime map should not be poisoned")
            .insert("run-1".to_string(), Arc::clone(&old_slot));

        let taken_state = old_slot
            .lock()
            .expect("old runtime slot should not be poisoned")
            .take()
            .expect("old runtime state should be present");
        let replacement_slot = Arc::new(Mutex::new(Some(42)));
        runs.lock()
            .expect("runtime map should not be poisoned")
            .insert("run-1".to_string(), Arc::clone(&replacement_slot));

        if runtime_should_restore(&cleared_runs, &runs, "run-1", &old_slot) {
            *old_slot
                .lock()
                .expect("old runtime slot should not be poisoned") = Some(taken_state);
        }

        assert!(old_slot
            .lock()
            .expect("old runtime slot should not be poisoned")
            .is_none());
        assert_eq!(
            *replacement_slot
                .lock()
                .expect("replacement runtime slot should not be poisoned"),
            Some(42)
        );
    }
}

#[cfg(all(test, unix))]
mod process_identity_tests {
    use super::*;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
    };

    #[test]
    fn abort_actor_preserves_a_tool_result_already_queued_by_the_real_reader() {
        let worktree = crate::test_support::TestWorktree::new("abort-reader-result");
        let gate = worktree.path().join("release-result");
        let run = RuntimeProviderRun::new(
            "abort-reader-result",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "default"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "reader-fixture".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec!["-c".into(), r#"
read -r initial
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"before-stop","name":"mcp__chariox__run_command","input":{"command":"printf done"}}]}}'
while [ ! -e "$RESULT_GATE" ]; do sleep 0.01; done
printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"before-stop","content":"done"}]}}'
while IFS= read -r line; do :; done
"#.into()],
                pty_env: BTreeMap::from([("RESULT_GATE".into(), gate.display().to_string())]),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        assert!(run.client_interface().is_chariox());
        let binding = crate::provider::initialize_claude_runtime(&run).unwrap();
        let mailbox = crate::provider::ProviderRunActorMailbox::default();
        mailbox.insert_claude_runtime(run.id().into(), binding.state);
        struct Cleanup(crate::provider::ProviderRunActorMailbox, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                self.0.clear_runtime(&self.1);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while !self.0.claude_owned_processes(&self.1).is_empty() {
                    assert!(
                        std::time::Instant::now() < until,
                        "the reader fixture must physically finish"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        let _cleanup = Cleanup(mailbox.clone(), run.id().into());
        let mut acceptance = mailbox
            .spawn_submit(
                "room".into(),
                run.id().into(),
                "agent".into(),
                "kernel-prompt".into(),
                run.clone(),
                crate::prompt_assembly::PromptEnvelope::new(
                    "begin",
                    "",
                    vec![],
                    crate::prompt_assembly::PromptManifest::current(),
                ),
            )
            .unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(done) = mailbox.drain_finished_submits().pop() {
                done.result.unwrap();
                break;
            }
            assert!(std::time::Instant::now() < until, "submit must finish");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        loop {
            match acceptance.try_recv() {
                Ok(receipt) => {
                    assert_eq!(
                        receipt,
                        crate::provider::ProviderPromptSubmitReceipt::Accepted
                    );
                    break;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < until,
                        "submit acceptance must finish"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("submit receipt closed: {error}"),
            }
        }
        let mut poll_in_progress = false;
        loop {
            if !poll_in_progress {
                poll_in_progress = mailbox
                    .spawn_output_poll(run.id().into(), run.clone())
                    .unwrap();
            }
            let finished = mailbox.drain_finished_output_polls();
            if !finished.is_empty() {
                poll_in_progress = false;
                if finished.into_iter().any(|job| {
                    job.result.unwrap().is_some_and(|batch| {
                        batch
                            .chunks
                            .iter()
                            .any(|chunk| chunk.merge_key.as_deref() == Some("before-stop"))
                    })
                }) {
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < until,
                "the normal actor must observe the invocation first"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        mailbox.output_ready_signal.take_ready_provider_run_ids();
        let before_result = mailbox.output_ready_signal.sequence();
        std::fs::write(&gate, b"ready").unwrap();
        while mailbox.output_ready_signal.sequence() == before_result {
            assert!(
                std::time::Instant::now() < until,
                "the real reader must queue the result before abort"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let owned_process = mailbox.claude_owned_process(run.id()).unwrap();
        owned_process.capture_prompt_abort().unwrap();
        owned_process.set_prompt_abort_context(Some("kernel-prompt"));
        mailbox.close_prompt_abort_output_admission(run.id());
        // This steer was admitted while the original turn still ran. Executing
        // its real write after capture must not erase the cancelled reader's owner.
        let mut steering = crate::prompt_assembly::PromptEnvelope::new(
            "finish the accepted work",
            "",
            vec![],
            crate::prompt_assembly::PromptManifest::current(),
        );
        steering.steering = true;
        let mut steering_receipt = mailbox
            .spawn_submit(
                "room".into(),
                run.id().into(),
                "agent".into(),
                "steer-before-stop".into(),
                run.clone(),
                steering,
            )
            .unwrap();
        loop {
            if let Some(done) = mailbox.drain_finished_submits().pop() {
                done.result.unwrap();
                break;
            }
            assert!(
                std::time::Instant::now() < until,
                "the admitted steer must finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        loop {
            match steering_receipt.try_recv() {
                Ok(receipt) => {
                    assert_eq!(
                        receipt,
                        crate::provider::ProviderPromptSubmitReceipt::Accepted
                    );
                    break;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < until,
                        "the steer receipt must finish"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("steer receipt closed: {error}"),
            }
        }
        assert_eq!(
            owned_process.prompt_abort_context().as_deref(),
            Some("kernel-prompt"),
            "an admitted steer erased the cancelled old reader's prompt owner"
        );
        assert!(
            !mailbox
                .spawn_output_poll(run.id().into(), run.clone())
                .unwrap(),
            "steering must not reopen cancelled output admission"
        );
        mailbox
            .spawn_abort(
                "room".into(),
                run.id().into(),
                "kernel-prompt".into(),
                run.clone(),
            )
            .unwrap();
        loop {
            if let Some(done) = mailbox.drain_finished_aborts().pop() {
                done.result.unwrap();
                break;
            }
            assert!(std::time::Instant::now() < until, "abort must finish");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (slot, mut state) = mailbox
            .runtime_registry
            .take_claude_runtime(run.id())
            .unwrap();
        let batch = crate::provider::claude_runtime::drain_claude_events(&run, &mut state).unwrap();
        mailbox
            .runtime_registry
            .restore_claude_runtime_if_live(run.id(), &slot, state);
        assert!(
            batch.chunks.iter().any(|chunk| {
                let value: serde_json::Value = serde_json::from_slice(&chunk.bytes).unwrap();
                value["id"] == "before-stop" && value["status"] == "completed"
            }),
            "abort discarded a completion already queued by its old reader"
        );
    }

    #[test]
    fn claude_process_identity_registry_recovers_poisoned_map_and_slot() {
        let registry = ProviderRunRuntimeRegistry::default();
        let identity = crate::runtime::kernel_access::process::inspect(std::process::id())
            .unwrap()
            .0;
        let slot = Arc::new(Mutex::new(Some(identity.clone())));
        registry
            .claude_processes
            .lock()
            .unwrap()
            .insert("fixture".into(), slot.clone());
        let map = registry.claude_processes.clone();
        assert!(std::thread::spawn(move || {
            let _guard = map.lock().unwrap();
            panic!("fixture map poison");
        })
        .join()
        .is_err());
        assert!(std::thread::spawn(move || {
            let _guard = slot.lock().unwrap();
            panic!("fixture slot poison");
        })
        .join()
        .is_err());
        assert_eq!(
            registry.claude_process_identities(),
            vec![("fixture".into(), identity)]
        );
        registry.clear_runtime_state("fixture", false);
        assert!(registry.claude_process_identities().is_empty());
    }

    #[test]
    fn finishing_old_claude_retirement_preserves_the_replacement_generation() {
        let run = RuntimeProviderRun::new(
            "retirement-generation",
            &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "fixture-pipe".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let registry = ProviderRunRuntimeRegistry::default();
        let old = crate::provider::initialize_claude_runtime(&run).unwrap();
        let process = old.state.owned_process();
        struct Release(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Release {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let release = Release(process.defer_cleanup_for_test());
        registry.insert_claude_runtime(run.id().into(), old.state);
        let (old_slot, old_state) = registry.take_claude_runtime(run.id()).unwrap();
        assert!(
            old_slot.lock().unwrap().is_none(),
            "the real old generation receiver is leased"
        );
        registry.clear_runtime(run.id(), false);
        let retired_record = registry
            .retiring_claude_runs
            .lock()
            .unwrap()
            .get(run.id())
            .unwrap()[0]
            .clone();
        let fresh = crate::provider::initialize_claude_runtime(&run).unwrap();
        let fresh_identity = fresh
            .state
            .process_identity_slot()
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        registry.insert_claude_runtime(run.id().into(), fresh.state);
        assert_eq!(registry.claude_owned_processes(run.id()).len(), 2);
        drop(release);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while retired_record
            .lease_outcome
            .load(std::sync::atomic::Ordering::Acquire)
            == 0
        {
            assert!(
                std::time::Instant::now() < until,
                "the real retired worker must report its leased-slot attempt"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            retired_record
                .lease_outcome
                .load(std::sync::atomic::Ordering::Acquire),
            1,
            "a context-None retirement must retain its leased receiver for the exact generation"
        );
        assert!(process.prompt_abort_context().is_none());
        assert_eq!(registry.claude_owned_processes(run.id()).len(), 2);
        registry.restore_claude_runtime_if_live(run.id(), &old_slot, old_state);
        assert_eq!(
            registry.claude_process_identities(),
            vec![(run.id().to_string(), fresh_identity.clone())],
            "returning the old lease must never replace the same-run successor"
        );
        while registry.claude_owned_processes(run.id()).len() != 1 {
            assert!(
                std::time::Instant::now() < until,
                "old generation cleanup must finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            registry.claude_process_identities(),
            vec![(run.id().to_string(), fresh_identity)]
        );
        assert!(registry.state_bound(run.id()));
        registry.clear_runtime(run.id(), false);
    }

    #[test]
    fn claude_launch_identity_survives_actor_lease_and_clear_blocks_late_restore() {
        let run = RuntimeProviderRun::new(
            "piped-process-identity",
            &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "fixture-pipe".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let binding = crate::provider::initialize_claude_runtime(&run).unwrap();
        let registry = ProviderRunRuntimeRegistry::default();
        registry.insert_claude_runtime(run.id().into(), binding.state);
        let before = registry.claude_process_identities();
        assert_eq!(before.len(), 1);
        let (slot, state) = registry.take_claude_runtime(run.id()).unwrap();
        assert_eq!(registry.claude_process_identities(), before);
        // Restart updates the shared identity even while the actor owns state.
        state
            .process_identity_slot()
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .start += 1;
        assert_ne!(registry.claude_process_identities(), before);
        registry.clear_runtime(run.id(), false);
        assert!(registry.claude_process_identities().is_empty());
        registry.restore_claude_runtime_if_live(run.id(), &slot, state);
        assert!(registry.claude_process_identities().is_empty());
    }
    #[test]
    fn claude_lease_return_during_retirement_handoff_preserves_both_contexts() {
        for captured in [false, true] {
            let run = RuntimeProviderRun::new(
                "retirement-handoff",
                &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
                ProviderLaunchResult {
                    endpoint_mode: AgentEndpointMode::External,
                    process_label: "fixture-pipe".into(),
                    pty_target: None,
                    pty_program: Some("/bin/sh".into()),
                    pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                    pty_env: Default::default(),
                    pty_env_remove: vec![],
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            let registry = ProviderRunRuntimeRegistry::default();
            let old = crate::provider::initialize_claude_runtime(&run).unwrap();
            let process = old.state.owned_process();
            if captured {
                process.capture_prompt_abort().unwrap();
                process.set_prompt_abort_context(Some("cancelled-handoff-prompt"));
            }
            registry.insert_claude_runtime(run.id().into(), old.state);
            let (slot, state) = registry.take_claude_runtime(run.id()).unwrap();
            let (entered, observing) = std::sync::mpsc::sync_channel(1);
            let (release, resume) = std::sync::mpsc::sync_channel(1);
            *registry.clear_handoff_probe.lock().unwrap() = Some((entered, resume));
            let clearing = std::thread::spawn({
                let registry = registry.clone();
                let id = run.id().to_string();
                move || registry.clear_runtime(&id, false)
            });
            observing
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            assert!(registry.cleared_runs.lock().unwrap().contains(run.id()));
            assert!(!registry
                .retiring_claude_runs
                .lock()
                .unwrap()
                .contains_key(run.id()));
            registry.restore_claude_runtime_if_live(run.id(), &slot, state);
            let returned = slot.lock().unwrap().is_some();
            release.send(()).unwrap();
            clearing.join().unwrap();
            assert!(returned, "the actual lease returned between tombstone and retirement registration was discarded; captured={captured}");
            let fresh = crate::provider::initialize_claude_runtime(&run).unwrap();
            let identity = fresh
                .state
                .process_identity_slot()
                .lock()
                .unwrap()
                .clone()
                .unwrap();
            registry.insert_claude_runtime(run.id().into(), fresh.state);
            assert_eq!(
                registry.claude_process_identities(),
                vec![(run.id().into(), identity)],
                "the old returned slot must never replace the same-run successor"
            );
            registry.clear_runtime(run.id(), false);
        }
    }

    /// A run whose real Claude child is in a long turn, and that child's process identity.
    fn claude_run_in_a_turn(
        run_id: &str,
    ) -> (
        RuntimeProviderRun,
        ProviderRunRuntimeRegistry,
        crate::runtime::kernel_access::process::ProcessIdentity,
    ) {
        let run = RuntimeProviderRun::new(
            run_id,
            &LaunchProviderRequest::new("s", "claude", "claude", "default", "default"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "fixture-pipe".into(),
                pty_target: None,
                pty_program: Some("/bin/sh".into()),
                pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let mut binding = crate::provider::initialize_claude_runtime(&run).unwrap();
        crate::provider::claude_runtime::submit_claude_prompt(
            &run,
            &mut binding.state,
            &crate::prompt_assembly::PromptEnvelope::new(
                "a long turn",
                "",
                vec![],
                crate::prompt_assembly::PromptManifest::current(),
            ),
        )
        .unwrap();
        let registry = ProviderRunRuntimeRegistry::default();
        registry.insert_claude_runtime(run.id().into(), binding.state);
        let identity = registry.claude_process_identities()[0].1.clone();
        (run, registry, identity)
    }

    /// Identity-checked cleanup guard for a test's Claude child process.
    struct EndChild {
        identity: crate::runtime::kernel_access::process::ProcessIdentity,
        signals: crate::runtime::owned_process_signals::OwnedProcessSignals,
        reaped: bool,
    }

    impl EndChild {
        fn capture(identity: crate::runtime::kernel_access::process::ProcessIdentity) -> Self {
            assert!(
                identity.alive(),
                "fixture Claude child must be alive when capturing its witness"
            );
            let signals =
                crate::runtime::owned_process_signals::OwnedProcessSignals::for_pid(identity.pid)
                    .expect("fixture Claude child witness should be captured while alive");
            Self {
                identity,
                signals,
                reaped: false,
            }
        }

        fn wait_exited(&mut self, timeout: std::time::Duration) {
            let pid = self.identity.pid as libc::pid_t;
            let deadline = std::time::Instant::now() + timeout;
            loop {
                let mut status = 0;
                let res = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
                if res > 0 {
                    self.reaped = true;
                    assert!(
                        self.identity.exited(),
                        "reaped Claude child identity should report exited"
                    );
                    return;
                }
                if res == -1 {
                    let error = std::io::Error::last_os_error();
                    match error.raw_os_error() {
                        Some(libc::EINTR) => continue,
                        Some(libc::ECHILD) => {
                            self.reaped = true;
                            assert!(
                                self.identity.exited(),
                                "waitpid returned ECHILD while the original Claude process still appeared alive"
                            );
                            return;
                        }
                        _ => panic!("waitpid({pid}) failed with unexpected error: {error}"),
                    }
                }
                assert_eq!(res, 0, "unexpected waitpid return value: {res}");
                assert!(
                    std::time::Instant::now() < deadline,
                    "the deleted agent's Claude process still runs during the prepared reload"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }

    impl Drop for EndChild {
        fn drop(&mut self) {
            if self.reaped {
                return;
            }
            if !self.identity.exited() {
                let _ = self.signals.kill_owned_processes();
            }
            let pid = self.identity.pid as libc::pid_t;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                let mut status = 0;
                let res = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
                if res > 0 {
                    self.reaped = true;
                    break;
                }
                if res == -1 {
                    match std::io::Error::last_os_error().raw_os_error() {
                        Some(libc::EINTR) => continue,
                        _ => break,
                    }
                }
                if std::time::Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn a_claude_turn_handed_over_to_a_hot_reload_outlives_the_runs_retirement() {
        crate::test_support::isolated_env_test!();
        let (run, registry, identity) = claude_run_in_a_turn("handed-over-turn");
        let end = EndChild::capture(identity);

        // The kernel stops for a prepared hot reload: the run's termination hands the running
        // turn over, and the actor then clears the run as for any stop.
        let prepared = crate::hot_reload::PreparedForTests::new();
        super::super::command_execution::execute_terminate_command(
            &registry,
            run.clone(),
            super::super::RunEnding::HandedOverToReload,
        )
        .unwrap();
        registry.clear_runtime(run.id(), false);

        assert!(
            registry.claude_owned_processes(run.id()).is_empty(),
            "the handed-over process is no longer this program's to retire"
        );
        assert!(registry.claude_process_identities().is_empty());
        // A retirement signals within its first polls; the next program adopts this process.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(end.identity.pid as libc::pid_t, &mut status, libc::WNOHANG) },
            0,
            "the handed-over Claude process keeps running for the next program"
        );
        assert!(
            end.identity.alive(),
            "the original handed-over Claude process is still alive"
        );
        drop(prepared);
    }

    // Review P1 & P2 on #1873: a prepared reload still serves requests for a moment. Deleting an
    // agent through DestroyAgent is a stop, not a handover, so its Claude turn ends with it.
    #[test]
    fn an_agent_deleted_while_a_reload_is_prepared_ends_its_claude_turn() {
        crate::test_support::isolated_env_test!();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("test tokio runtime should build");
        rt.block_on(async {
            let worktree = crate::test_support::TestWorktree::new("claude-delete-during-reload");
            let mut app =
                crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                    .expect("daemon should boot");
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(worktree.session_request())
                .expect("session should be created");
            let session_id = session.id().to_string();
            let agent_id = agent.id().to_string();
            let launch =
                LaunchProviderRequest::new(&session_id, "claude", "claude", "default", "default")
                    .with_agent_id(&agent_id);
            let mut run = RuntimeProviderRun::new(
                "deleted-during-reload",
                &launch,
                ProviderLaunchResult {
                    endpoint_mode: AgentEndpointMode::External,
                    process_label: "fixture-pipe".into(),
                    pty_target: None,
                    pty_program: Some("/bin/sh".into()),
                    pty_args: vec!["-c".into(), "while IFS= read -r line; do :; done".into()],
                    pty_env: Default::default(),
                    pty_env_remove: vec![],
                    working_directory: Some(worktree.path().to_path_buf()),
                    structured_endpoint: Some("stdio://claude".into()),
                },
            );
            run.mark_running();
            app.providers_mut().insert_run_for_test(run.clone());
            app.update_provider_run_projection(run.clone());
            let mut binding = crate::provider::initialize_claude_runtime(&run).unwrap();
            crate::provider::claude_runtime::submit_claude_prompt(
                &run,
                &mut binding.state,
                &crate::prompt_assembly::PromptEnvelope::new(
                    "a long turn",
                    "",
                    vec![],
                    crate::prompt_assembly::PromptManifest::current(),
                ),
            )
            .unwrap();
            app.providers()
                .apply_runtime_binding(
                    run.id(),
                    crate::provider::ProviderRuntimeBinding::Claude(binding),
                )
                .unwrap();
            let identity = app
                .providers()
                .read()
                .launched_process_identities()
                .into_iter()
                .find(|(id, _)| id == run.id())
                .expect("the live Claude run should publish its process identity")
                .1;
            let mut end = EndChild::capture(identity);

            let app = std::sync::Arc::new(tokio::sync::Mutex::new(app));
            let router =
                crate::runtime::router::CommandRouter::with_interactive_capacity(app.clone(), 4);

            let prepared = crate::hot_reload::PreparedForTests::new();
            let request =
                crate::local::LocalDaemonRequest::DestroyAgent(crate::local::DestroyAgentRequest {
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                });
            let command = crate::runtime::command::KernelCommand::from_local_request(
                "destroy-agent-during-reload",
                None,
                None,
                &request,
            );
            let response = router
                .dispatch(command, request)
                .await
                .expect("DestroyAgent should succeed during a prepared reload");
            assert!(
                matches!(
                    response,
                    crate::local::LocalDaemonResponse::AgentDestroyed { .. }
                ),
                "expected AgentDestroyed, got {response:?}"
            );

            end.wait_exited(std::time::Duration::from_secs(10));
            drop(prepared);
        });
    }
}
