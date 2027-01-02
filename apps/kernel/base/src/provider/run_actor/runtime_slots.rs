// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::error::DaemonError;
use crate::provider::opencode_runtime::OpenCodeRuntimeState;
use crate::provider::{AntigravityRuntimeState, ClaudeRuntimeState, CodexRuntimeState};

pub type AntigravityRuntimeSlot = Arc<Mutex<Option<AntigravityRuntimeState>>>;
pub type ClaudeRuntimeSlot = Arc<Mutex<Option<ClaudeRuntimeState>>>;
pub type CodexRuntimeSlot = Arc<Mutex<Option<CodexRuntimeState>>>;
pub type OpenCodeRuntimeSlot = Arc<Mutex<Option<OpenCodeRuntimeState>>>;

pub struct RetiringClaudeRuntime {
    process: crate::provider::claude_runtime::ClaudeRuntimeProcess,
    // Keep the old I/O slot alive until its exact child and descendants exit.
    slot: Option<ClaudeRuntimeSlot>,
    #[cfg(any(test, feature = "test-support"))]
    lease_observed: std::sync::atomic::AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    pub lease_outcome: std::sync::atomic::AtomicU8,
}

#[derive(Clone, Default)]
pub struct ProviderRunRuntimeRegistry {
    antigravity_runs: Arc<Mutex<BTreeMap<String, AntigravityRuntimeSlot>>>,
    antigravity_metadata_spawn_gates:
        Arc<Mutex<BTreeMap<String, crate::provider::ProviderSpawnGate>>>,
    pub finished_output_polls: Arc<Mutex<Vec<super::finished_jobs::FinishedProviderOutputPollJob>>>,
    pub output_publications: super::finished_jobs::OutputPublications,
    claude_runs: Arc<Mutex<BTreeMap<String, ClaudeRuntimeSlot>>>,
    pub claude_processes:
        Arc<Mutex<BTreeMap<String, crate::runtime::kernel_access::process::ProcessIdentitySlot>>>,
    claude_owned_processes:
        Arc<Mutex<BTreeMap<String, crate::provider::claude_runtime::ClaudeRuntimeProcess>>>,
    claude_metadata_discovery: Arc<
        Mutex<
            BTreeMap<
                String,
                (
                    crate::provider::ProviderCredentialEnvironment,
                    crate::provider::ProviderSpawnGate,
                ),
            >,
        >,
    >,
    pub retiring_claude_runs: Arc<Mutex<BTreeMap<String, Vec<Arc<RetiringClaudeRuntime>>>>>,
    codex_runs: Arc<Mutex<BTreeMap<String, CodexRuntimeSlot>>>,
    opencode_runs: Arc<Mutex<BTreeMap<String, OpenCodeRuntimeSlot>>>,
    pub cleared_runs: Arc<Mutex<BTreeSet<String>>>,
    assessment_outputs: Arc<Mutex<BTreeMap<String, crate::provider::ProviderPromptSignalBatch>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub clear_handoff_probe: Arc<Mutex<Option<ClearHandoffProbe>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub submit_probes: super::submit_probe::SubmitProbes,
}

#[cfg(any(test, feature = "test-support"))]
type ClearHandoffProbe = (
    std::sync::mpsc::SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
);

/// Whether a managed provider process can still be hosting background commands (row 2882).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundProcessLiveness {
    /// The provider process is parked or exited, so neither OS child commands nor in-process
    /// helpers (`Agent`/`Task`) can still be running inside it.
    ProcessGone,
    /// The provider process is alive with zero non-helper OS descendants, so no process-backed
    /// background command remains.
    AliveWithoutDescendants,
    /// Process state is unknown or non-helper OS descendants are still running.
    AliveOrUnknown,
}

impl ProviderRunRuntimeRegistry {
    pub fn store_assessment_output(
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

    pub fn take_assessment_output(
        &self,
        run_id: &str,
    ) -> Option<crate::provider::ProviderPromptSignalBatch> {
        self.assessment_outputs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id)
    }
    pub fn insert_claude_runtime(&self, run_id: String, state: ClaudeRuntimeState) {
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
        self.claude_metadata_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                run_id.clone(),
                (
                    state.metadata_discovery_credentials(),
                    state.spawn_gate().clone(),
                ),
            );
        self.claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub fn insert_codex_runtime(&self, run_id: String, state: CodexRuntimeState) {
        self.clear_tombstone(&run_id);
        self.codex_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub fn insert_opencode_runtime(&self, run_id: String, state: OpenCodeRuntimeState) {
        self.clear_tombstone(&run_id);
        self.opencode_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub fn insert_antigravity_runtime(&self, run_id: String, state: AntigravityRuntimeState) {
        self.clear_tombstone(&run_id);
        self.antigravity_metadata_spawn_gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.clone(), state.spawn_gate().clone());
        self.antigravity_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id, Arc::new(Mutex::new(Some(state))));
    }

    pub fn state_bound(&self, run_id: &str) -> bool {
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

    pub fn clear_runtime(&self, run_id: &str, stop_opencode: bool) {
        self.cleared_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string());
        #[cfg(any(test, feature = "test-support"))]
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

    pub fn claude_process_identities(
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

    pub fn claude_owned_process(
        &self,
        run_id: &str,
    ) -> Option<crate::provider::claude_runtime::ClaudeRuntimeProcess> {
        self.claude_owned_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned()
    }

    pub fn claude_owned_processes(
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
        self.claude_metadata_discovery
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
            #[cfg(any(test, feature = "test-support"))]
            lease_observed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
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
                    #[cfg(any(test, feature = "test-support"))]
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
                #[cfg(any(test, feature = "test-support"))]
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
    pub fn release_handed_over_claude(&self, run_id: &str) {
        self.claude_owned_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        self.claude_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        self.claude_metadata_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
    }

    pub fn claude_metadata_discovery_context(
        &self,
        run_id: &str,
    ) -> Result<
        (
            crate::provider::ProviderCredentialEnvironment,
            crate::provider::ProviderSpawnGate,
        ),
        DaemonError,
    > {
        self.claude_metadata_discovery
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

    pub fn antigravity_metadata_spawn_gate(
        &self,
        run_id: &str,
    ) -> Result<crate::provider::ProviderSpawnGate, DaemonError> {
        self.antigravity_metadata_spawn_gates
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

    pub fn clear_runtime_state(&self, run_id: &str, stop_opencode: bool) {
        self.take_assessment_output(run_id);
        self.retire_claude_runtime(run_id);
        self.antigravity_metadata_spawn_gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
        clear_runtime_state(
            &self.antigravity_runs,
            &self.codex_runs,
            &self.opencode_runs,
            run_id,
            stop_opencode,
        );
    }

    /// What a terminated Claude run still owes the history (see `take_closing_compaction_chunks`).
    pub fn take_claude_closing_chunks(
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

    pub fn take_cancelled_claude_output(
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

    pub fn take_claude_runtime(
        &self,
        run_id: &str,
    ) -> Result<(ClaudeRuntimeSlot, ClaudeRuntimeState), DaemonError> {
        take_claude_runtime(&self.claude_runs, run_id)
    }

    pub fn take_codex_runtime(
        &self,
        run_id: &str,
    ) -> Result<(CodexRuntimeSlot, CodexRuntimeState), DaemonError> {
        take_codex_runtime(&self.codex_runs, run_id)
    }

    pub fn take_opencode_runtime(
        &self,
        run_id: &str,
    ) -> Result<(OpenCodeRuntimeSlot, OpenCodeRuntimeState), DaemonError> {
        take_opencode_runtime(&self.opencode_runs, run_id)
    }

    pub fn take_antigravity_runtime(
        &self,
        run_id: &str,
    ) -> Result<(AntigravityRuntimeSlot, AntigravityRuntimeState), DaemonError> {
        take_antigravity_runtime(&self.antigravity_runs, run_id)
    }

    pub fn opencode_slot(&self, run_id: &str) -> Result<OpenCodeRuntimeSlot, DaemonError> {
        opencode_slot(&self.opencode_runs, run_id)
    }

    /// Claude runs whose process ended while idle, each with whether it ended
    /// before it took any turn. A run a command holds now is not idle: that
    /// command sees the exit itself.
    pub fn claude_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<(String, bool)> {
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
                let mut slot = match slot.try_lock() {
                    Ok(guard) => guard,
                    Err(std::sync::TryLockError::Poisoned(guard)) => guard.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => return None,
                };
                let state = slot.as_mut()?;
                crate::provider::claude_runtime::claude_runtime_child_exited(state)
                    .then(|| (run_id, state.took_no_turn()))
            })
            .collect()
    }

    /// Antigravity runs whose ACP child process exited while idle (no prompt in flight).
    pub fn antigravity_runs_exited_while_idle(&self, only: Option<&str>) -> Vec<String> {
        let slots = self
            .antigravity_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(run_id, _)| only.is_none_or(|only| only == run_id.as_str()))
            .map(|(run_id, slot)| (run_id.clone(), slot.clone()))
            .collect::<Vec<_>>();
        slots
            .into_iter()
            .filter_map(|(run_id, slot)| {
                let mut slot = match slot.try_lock() {
                    Ok(guard) => guard,
                    Err(std::sync::TryLockError::Poisoned(guard)) => guard.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => return None,
                };
                let state = slot.as_mut()?;
                crate::provider::antigravity_runtime::antigravity_run_exited_while_idle(state)
                    .then_some(run_id)
            })
            .collect()
    }

    /// Whether `run_id` currently owns an unparked Claude runtime process slot.
    pub fn claude_run_has_live_unparked_process(&self, run_id: &str) -> bool {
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

    /// Inspects whether a managed provider process slot for `run_id` is parked/dead, alive with
    /// zero live non-helper descendant OS processes, or still alive with descendants / unknown.
    pub fn background_process_liveness(&self, run_id: &str) -> BackgroundProcessLiveness {
        let slot = self
            .claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .cloned();
        let Some(slot) = slot else {
            return BackgroundProcessLiveness::AliveOrUnknown;
        };
        // A slot with `None` (or held by another command) is busy (e.g. an output poll or
        // metadata read temporarily took the state out), never parked or dead.
        match slot.try_lock() {
            Ok(guard) => match guard.as_ref() {
                None => return BackgroundProcessLiveness::AliveOrUnknown,
                Some(state) if state.is_process_parked() => {
                    return BackgroundProcessLiveness::ProcessGone;
                }
                Some(_) => {}
            },
            Err(std::sync::TryLockError::Poisoned(guard)) => match guard.into_inner().as_ref() {
                None => return BackgroundProcessLiveness::AliveOrUnknown,
                Some(state) if state.is_process_parked() => {
                    return BackgroundProcessLiveness::ProcessGone;
                }
                Some(_) => {}
            },
            Err(std::sync::TryLockError::WouldBlock) => {
                return BackgroundProcessLiveness::AliveOrUnknown;
            }
        }
        let identity = self
            .claude_processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run_id)
            .and_then(|slot| {
                slot.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            });
        let Some(identity) = identity else {
            return BackgroundProcessLiveness::AliveOrUnknown;
        };
        if identity.exited() {
            return BackgroundProcessLiveness::ProcessGone;
        }
        let Some(children) = crate::runtime::kernel_access::process::descendants_checked(&identity)
        else {
            return BackgroundProcessLiveness::AliveOrUnknown;
        };
        if children
            .into_iter()
            .any(|child| !is_internal_provider_helper(&child))
        {
            BackgroundProcessLiveness::AliveOrUnknown
        } else {
            BackgroundProcessLiveness::AliveWithoutDescendants
        }
    }

    /// Stops an idle Claude CLI child while retaining its runtime state for
    /// seamless `--resume` on the next prompt. Returns `false` if leased or busy.
    pub fn park_idle_claude_process(&self, run: &crate::provider::RuntimeProviderRun) -> bool {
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

    pub fn runtime_slot_missing_or_empty_claude(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_claude(&self.claude_runs, run_id)
    }

    pub fn runtime_slot_missing_or_empty_codex(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_codex(&self.codex_runs, run_id)
    }

    pub fn runtime_slot_missing_or_empty_opencode(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_opencode(&self.opencode_runs, run_id)
    }

    pub fn runtime_slot_missing_or_empty_antigravity(&self, run_id: &str) -> bool {
        runtime_slot_missing_or_empty_antigravity(&self.antigravity_runs, run_id)
    }

    pub fn restore_claude_runtime_if_live(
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

    pub fn restore_codex_runtime_if_live(
        &self,
        run_id: &str,
        slot: &CodexRuntimeSlot,
        state: CodexRuntimeState,
    ) {
        restore_codex_runtime_if_live(&self.codex_runs, &self.cleared_runs, run_id, slot, state);
    }

    pub fn restore_opencode_runtime_if_live(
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

    pub fn restore_antigravity_runtime_if_live(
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
    pub fn busy_runs(&self) -> Vec<String> {
        let mut runs = busy_slot_runs(&self.claude_runs);
        runs.extend(busy_slot_runs(&self.codex_runs));
        runs.extend(busy_slot_runs(&self.antigravity_runs));
        runs.extend(busy_slot_runs(&self.opencode_runs));
        runs
    }

    #[cfg(test)]
    pub(crate) fn insert_empty_claude_slot_for_test(&self, run_id: &str) -> ClaudeRuntimeSlot {
        let slot = Arc::new(Mutex::new(None));
        self.claude_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run_id.to_string(), Arc::clone(&slot));
        slot
    }

    fn clear_tombstone(&self, run_id: &str) {
        self.cleared_runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
    }
}

/// Positively identifies Chariox's own provider helper processes from their executable name and
/// invoked script path so a user command whose arguments happen to mention a helper name (e.g.
/// `grep mcp-proxy log.txt`) is never mistaken for an internal helper.
fn is_internal_provider_helper_cmd(executable: &str, argv: &[&str]) -> bool {
    let exe_name = std::path::Path::new(executable)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if exe_name == "chariox-mcp-proxy" || exe_name.starts_with("language_server_") {
        return true;
    }
    if matches!(exe_name, "node" | "node.exe" | "bun" | "deno") {
        for arg in argv.iter().skip(1) {
            if matches!(*arg, "-e" | "--eval" | "-p" | "--print" | "-c" | "--") {
                return false;
            }
            if arg.starts_with('-') {
                continue;
            }
            return std::path::Path::new(arg)
                .file_name()
                .and_then(|name| name.to_str())
                == Some("chariox-steer-hook.mjs");
        }
    }
    false
}

fn is_internal_provider_helper(
    child: &crate::runtime::kernel_access::process::ProcessIdentity,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(cmdline) = std::fs::read(format!("/proc/{}/cmdline", child.pid)) else {
            return false;
        };
        let args: Vec<String> = cmdline
            .split(|b| *b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        is_internal_provider_helper_cmd(&child.executable, &refs)
    }
    #[cfg(not(target_os = "linux"))]
    {
        is_internal_provider_helper_cmd(&child.executable, &[])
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

pub fn opencode_slot(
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

pub fn take_claude_runtime(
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

pub fn take_codex_runtime(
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

pub fn take_opencode_runtime(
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

pub fn runtime_slot_missing_or_empty_claude(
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

pub fn runtime_slot_missing_or_empty_codex(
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

pub fn runtime_slot_missing_or_empty_opencode(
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

pub fn restore_codex_runtime_if_live(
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

pub fn restore_opencode_runtime_if_live(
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

pub fn take_antigravity_runtime(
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

pub fn runtime_slot_missing_or_empty_antigravity(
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

pub fn restore_antigravity_runtime_if_live(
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
pub fn runtime_should_restore<T>(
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

pub fn clear_runtime_state(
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

    #[test]
    fn row2882_busy_taken_or_locked_claude_slot_is_alive_or_unknown() {
        let registry = ProviderRunRuntimeRegistry::default();
        // Simulate an in-flight output poll / metadata read that temporarily took the Claude state
        // out of its slot (`None`): must stay AliveOrUnknown, never ProcessGone.
        let taken_slot = Arc::new(Mutex::new(None));
        let locked_slot = Arc::new(Mutex::new(None));
        registry
            .claude_runs
            .lock()
            .unwrap()
            .insert("run-taken".to_string(), Arc::clone(&taken_slot));
        registry
            .claude_runs
            .lock()
            .unwrap()
            .insert("run-locked".to_string(), Arc::clone(&locked_slot));

        assert_eq!(
            registry.background_process_liveness("run-taken"),
            super::BackgroundProcessLiveness::AliveOrUnknown
        );
        let _hold = locked_slot.lock().unwrap();
        assert_eq!(
            registry.background_process_liveness("run-locked"),
            super::BackgroundProcessLiveness::AliveOrUnknown
        );
    }

    #[test]
    fn row2882_internal_provider_helper_requires_positive_command_match() {
        assert!(!super::is_internal_provider_helper_cmd(
            "/usr/bin/bash",
            &["bash", "-c", "grep mcp-proxy log.txt"]
        ));
        assert!(!super::is_internal_provider_helper_cmd(
            "/usr/bin/grep",
            &["grep", "mcp-proxy", "output.log"]
        ));
        assert!(!super::is_internal_provider_helper_cmd(
            "/usr/bin/node",
            &["node", "-e", "console.log('chariox-steer-hook.mjs')"]
        ));
        assert!(super::is_internal_provider_helper_cmd(
            "/usr/bin/node",
            &["node", "./chariox-steer-hook.mjs"]
        ));
        assert!(super::is_internal_provider_helper_cmd(
            "/opt/antigravity/bin/language_server_linux_x64",
            &["language_server_linux_x64"]
        ));
        assert!(super::is_internal_provider_helper_cmd(
            "/usr/local/bin/chariox-mcp-proxy",
            &["chariox-mcp-proxy"]
        ));
    }
}
