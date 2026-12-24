use std::sync::{Arc, Mutex};

use crate::error::DaemonError;
use crate::provider::opencode_binding::OpenCodeRunSelection;
use crate::provider::{ProviderPromptSignalBatch, ProviderResumeState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderPromptSubmitAcknowledgement {
    pub(crate) resume_state: ProviderResumeState,
}

/// What the provider is known to have done with a submitted prompt. Only
/// `Rejected` proves the prompt was not taken; any other failure may follow a
/// provider write and must not be replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderPromptSubmitReceipt {
    Accepted,
    Rejected,
    /// Not taken either: the turn a steer was meant for had ended.
    SteeredTurnEnded(&'static str),
    OpenCodeConflict,
    Uncertain,
}

impl ProviderPromptSubmitReceipt {
    pub(super) fn from_result(
        result: &Result<ProviderPromptSubmitAcknowledgement, DaemonError>,
    ) -> Self {
        match result {
            Ok(_) => Self::Accepted,
            Err(DaemonError::ProviderPromptSteerRejected { source }) => match **source {
                DaemonError::SteeredTurnEnded { provider, .. } => Self::SteeredTurnEnded(provider),
                _ => Self::Rejected,
            },
            Err(DaemonError::OpenCodeSteerConflict) => Self::OpenCodeConflict,
            Err(_) => Self::Uncertain,
        }
    }
}

pub(crate) struct FinishedProviderPromptSubmitJob {
    pub(crate) session_id: String,
    pub(crate) provider_run_id: String,
    pub(crate) agent_id: String,
    pub(crate) prompt_id: String,
    pub(crate) result: Result<ProviderPromptSubmitAcknowledgement, DaemonError>,
    pub(crate) settlement_retry_attempt: u32,
    pub(crate) failure: DeliveryFailureReport,
}

/// How far a failed delivery got before this job settles it.
pub(crate) enum DeliveryFailureReport {
    /// The provider's failure is not in the Room yet.
    Unreported,
    /// The failure's output is already in the Room: a retry only writes the settlement.
    Reported,
    /// A local dispatch failure whose settlement could not be written yet: its retry ends the
    /// turn with this reason and outcome and leaves the provider run as the dispatch left it.
    Local(Box<LocalDeliveryFailure>),
}

pub(crate) struct LocalDeliveryFailure {
    pub(crate) reason: String,
    pub(crate) outcome: Option<crate::provider::TurnOutcome>,
    pub(crate) provider_termination: Option<crate::provider::ProviderRunTermination>,
}

pub(crate) struct FinishedProviderPromptAbortJob {
    pub(crate) session_id: String,
    pub(crate) provider_run_id: String,
    pub(crate) prompt_id: String,
    pub(crate) result: Result<(), DaemonError>,
}

pub(crate) struct FinishedProviderRunSelectionSyncJob {
    pub(crate) provider_run_id: String,
    pub(crate) result: Result<OpenCodeRunSelection, DaemonError>,
}

// Every finished batch settles through exactly one registered prompt identity.
// Proposals, including their retries, never consume an ordinary poll's identity.
pub(crate) enum ProviderOutputPromptIdentity {
    InFlightPoll,
    Captured(String),
}

// A received batch stays owned across dequeue and durable retries, until its
// history publication has been handed off. Weak records do not retain jobs.
pub(crate) struct OutputPublicationClaim(Arc<()>);

#[derive(Clone, Default)]
pub(super) struct OutputPublications(
    Arc<Mutex<std::collections::BTreeMap<String, Vec<std::sync::Weak<()>>>>>,
);

impl OutputPublications {
    pub(super) fn claim(&self, run_id: &str) -> OutputPublicationClaim {
        let claim = OutputPublicationClaim(Arc::new(()));
        let mut runs = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let claims = runs.entry(run_id.to_string()).or_default();
        claims.retain(|claim| claim.strong_count() != 0);
        claims.push(Arc::downgrade(&claim.0));
        claim
    }

    /// Runs with a received batch not yet published: its turn may be completing.
    pub(super) fn pending_runs(&self) -> Vec<String> {
        let mut runs = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.retain(|_, claims| {
            claims.retain(|claim| claim.strong_count() != 0);
            !claims.is_empty()
        });
        runs.keys().cloned().collect()
    }

    pub(super) fn pending(&self, run_id: &str) -> bool {
        let mut runs = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(claims) = runs.get_mut(run_id) else {
            return false;
        };
        claims.retain(|claim| claim.strong_count() != 0);
        if claims.is_empty() {
            runs.remove(run_id);
            false
        } else {
            true
        }
    }
}

pub(crate) struct FinishedProviderOutputPollJob {
    pub(crate) prompt_identity: ProviderOutputPromptIdentity,
    pub(crate) provider_run_id: String,
    pub(crate) result: Result<Option<ProviderPromptSignalBatch>, DaemonError>,
    pub(crate) publication: Option<OutputPublicationClaim>,
    pub(crate) settlement_retry_attempt: u32,
}

pub(super) fn push_finished_submit(
    finished_submits: &Arc<Mutex<Vec<FinishedProviderPromptSubmitJob>>>,
    finished: FinishedProviderPromptSubmitJob,
) {
    match finished_submits.lock() {
        Ok(mut jobs) => jobs.push(finished),
        Err(error) => {
            crate::logging::error_with_fields(
                "daemon.provider_run_actor",
                "structured prompt submit completion queue poisoned",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub(super) fn push_finished_abort(
    finished_aborts: &Arc<Mutex<Vec<FinishedProviderPromptAbortJob>>>,
    finished: FinishedProviderPromptAbortJob,
) {
    match finished_aborts.lock() {
        Ok(mut jobs) => jobs.push(finished),
        Err(error) => {
            crate::logging::error_with_fields(
                "daemon.provider_run_actor",
                "structured prompt abort completion queue poisoned",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub(super) fn push_finished_selection_sync(
    finished_selection_syncs: &Arc<Mutex<Vec<FinishedProviderRunSelectionSyncJob>>>,
    finished: FinishedProviderRunSelectionSyncJob,
) {
    match finished_selection_syncs.lock() {
        Ok(mut jobs) => jobs.push(finished),
        Err(error) => {
            crate::logging::error_with_fields(
                "daemon.provider_run_actor",
                "provider run selection sync completion queue poisoned",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub(super) fn push_finished_output_poll(
    finished_output_polls: &Arc<Mutex<Vec<FinishedProviderOutputPollJob>>>,
    publications: &OutputPublications,
    mut finished: FinishedProviderOutputPollJob,
) {
    if finished.publication.is_none() && matches!(&finished.result, Ok(Some(_))) {
        finished.publication = Some(publications.claim(&finished.provider_run_id));
    }
    crate::logging::debug_with_fields(
        "daemon.provider_run_actor",
        "finished output poll pushed",
        serde_json::json!({
            "provider_run_id": finished.provider_run_id,
            "result_kind": match &finished.result {
                Ok(Some(batch)) => serde_json::json!({
                    "type": "batch",
                    "chunks": batch.chunks.len(),
                    "completions": batch.completions.len(),
                    "prompt_completed": batch.prompt_completed,
                }),
                Ok(None) => serde_json::json!({ "type": "none" }),
                Err(error) => serde_json::json!({ "type": "error", "error": error.to_string() }),
            },
        }),
    );
    match finished_output_polls.lock() {
        Ok(mut jobs) => jobs.push(finished),
        Err(error) => {
            crate::logging::error_with_fields(
                "daemon.provider_run_actor",
                "provider run output poll completion queue poisoned",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
        }
    }
}

pub(super) fn drain_finished_submits(
    finished_submits: &Arc<Mutex<Vec<FinishedProviderPromptSubmitJob>>>,
) -> Vec<FinishedProviderPromptSubmitJob> {
    drain_finished_jobs(
        finished_submits,
        "structured prompt submit completion queue poisoned",
    )
}

pub(super) fn drain_finished_aborts(
    finished_aborts: &Arc<Mutex<Vec<FinishedProviderPromptAbortJob>>>,
) -> Vec<FinishedProviderPromptAbortJob> {
    drain_finished_jobs(
        finished_aborts,
        "structured prompt abort completion queue poisoned",
    )
}

pub(super) fn drain_finished_selection_syncs(
    finished_selection_syncs: &Arc<Mutex<Vec<FinishedProviderRunSelectionSyncJob>>>,
) -> Vec<FinishedProviderRunSelectionSyncJob> {
    drain_finished_jobs(
        finished_selection_syncs,
        "provider run selection sync completion queue poisoned",
    )
}

pub(super) fn drain_finished_output_polls(
    finished_output_polls: &Arc<Mutex<Vec<FinishedProviderOutputPollJob>>>,
) -> Vec<FinishedProviderOutputPollJob> {
    drain_finished_jobs(
        finished_output_polls,
        "provider run output poll completion queue poisoned",
    )
}

fn drain_finished_jobs<T>(jobs: &Arc<Mutex<Vec<T>>>, poison_message: &'static str) -> Vec<T> {
    match jobs.lock() {
        Ok(mut jobs) => std::mem::take(&mut *jobs),
        Err(error) => {
            crate::logging::error_with_fields(
                "daemon.provider_run_actor",
                poison_message,
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
            Vec::new()
        }
    }
}

// MP-08 / MP-10: a run's output lane cannot consume another run's batch.
pub(super) fn drain_finished_output_polls_for_run(
    jobs: &Arc<Mutex<Vec<FinishedProviderOutputPollJob>>>,
    run_id: &str,
) -> Vec<FinishedProviderOutputPollJob> {
    let Ok(mut jobs) = jobs.lock() else {
        crate::logging::error_with_fields(
            "daemon.provider_run_actor",
            "provider run output poll completion queue poisoned",
            serde_json::json!({}),
        );
        return Vec::new();
    };
    let (selected, retained) = std::mem::take(&mut *jobs)
        .into_iter()
        .partition(|job| job.provider_run_id == run_id);
    *jobs = retained;
    selected
}
