// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Idempotent first installs and local updates on the existing kernel writer.
//! This records no client assertion of trust, approval, containment or worker
//! health.
mod api;
mod commit;
mod deployment_consent;
mod public_ops;
mod store;
#[cfg(test)]
mod tests;
mod transitions;
pub use deployment_consent::{ConsentStatus, ConsentedApp, DeploymentConsent, CONSENT_TTL_MS};
pub use public_ops::{
    new_rights_of, AppUpdateQuestion, InstallApprovalChallenge, InstallReviewDisposition,
};
pub use store::{OPEN_UPDATE_QUESTIONS, UNFINISHED_INSTALLS};

use super::{
    app_activation::CommittedAppActivation, app_worker_lifecycle::ActiveStartAdmission,
    DurableKernelStateStore, DurableWriterRequest,
};
use crate::{
    error::DaemonError,
    runtime::{app_operation_budget::AppOperationBudget, app_worker::FirstInstallHealth},
};
use chariox_app_runtime::{
    installation::{CapabilityApproval, StageToken, StageTrustBinding, VerifiedInstallCandidate},
    publisher_trust::TrustedPublisherSnapshot,
};
use rusqlite::Connection;
use std::sync::{mpsc, Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InstallOperationError {
    #[error("app_install_invalid")]
    Invalid,
    #[error("app_install_not_found")]
    NotFound,
    #[error("app_install_conflict")]
    Conflict,
    #[error("app_install_approval_required")]
    ApprovalRequired,
    #[error("app_install_stale")]
    Stale,
    #[error("app_install_limit")]
    Limit,
    #[error("app_install_stopped")]
    Stopped,
    #[error("app_lifecycle_deadline")]
    Deadline,
    #[error("app_install_storage")]
    Storage,
    #[error("app_install_commit_unknown")]
    CommitUnknown,
    #[error("app_update_schema_downgrade")]
    SchemaDowngrade,
    #[error("app_register_new_version_required")]
    ImmutableVersion,
    #[error("app_register_publisher_conflict")]
    PublisherConflict,
}
type Result<T> = std::result::Result<T, InstallOperationError>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPhase {
    Preparing,
    AwaitingApproval,
    Starting,
    Committed,
    Cancelled,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOperation {
    pub input: Option<InstallInput>,
    pub review: Option<serde_json::Value>,
    pub interaction_id: Option<String>,
    pub request_id: String,
    pub token: StageToken,
    pub package_digest: String,
    pub phase: InstallPhase,
    pub attempt: Option<String>,
    pub failure: Option<String>,
    pub cleanup_pending: bool,
    /// The owner approved its capabilities (recorded with the staged release).
    pub approved: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InstallInput {
    #[serde(default)]
    pub source: chariox_app_runtime::installation::channel::AcquisitionSource,
    /// Dev signing changes the archive digest; retries retain the uploaded revision.
    #[serde(default)]
    pub expected_upload_digest: Option<String>,
    pub session_id: String,
    pub upload_handle: String,
    /// A local replacement of an existing installation; `None` installs anew.
    pub update: Option<UpdateTarget>,
    /// Protocol 367: a deployment copy's install from the local release store
    /// (`upload_handle` is empty).
    pub deployment: Option<DeploymentInstall>,
    /// Row 2571: consent recorded when the owner's own agent asks for an install
    /// in a turn the person started (never populated for outside agents, guests,
    /// or autonomous timer/schedule/event turns).
    #[serde(default)]
    pub owner_turn_consent: Option<OwnerTurnConsent>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OwnerTurnConsent {
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub turn_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeploymentInstall {
    /// The interaction of the owner's deployment consent.
    pub consent: String,
    pub deployment_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UpdateTarget {
    pub installation_id: String,
    pub expected_generation: u64,
    /// The kernel began this update by itself. Nobody pressed Get, so its Store source is no
    /// consent: the owner is asked when it adds rights.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub begun_by_kernel: bool,
}
/// What an install or update stands on when the kernel begins it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallConsent {
    /// The request itself: its source and capabilities decide whether the owner is asked.
    Request,
    /// Row 2571: the owner's own agent, in a turn the person started.
    OwnerTurn(OwnerTurnConsent),
    /// Nobody asked for it: the kernel's own update check began it.
    BegunByKernel,
}
impl From<Option<OwnerTurnConsent>> for InstallConsent {
    fn from(consent: Option<OwnerTurnConsent>) -> Self {
        consent.map_or(Self::Request, Self::OwnerTurn)
    }
}

/// Minted only after reading the existing exact staged capability approval and
/// current enrolled signer on the writer. Not serializable or caller-created.
pub struct ApprovedFirstInstall {
    owner: String,
    request_id: String,
    attempt: String,
    binding: StageTrustBinding,
    trust: TrustedPublisherSnapshot,
    approval: CapabilityApproval,
}
impl ApprovedFirstInstall {
    pub fn binding(&self) -> &StageTrustBinding {
        &self.binding
    }
    pub fn trust(&self) -> &TrustedPublisherSnapshot {
        &self.trust
    }
}
pub struct FirstInstallCommitted {
    pub activation: CommittedAppActivation,
    pub active: ActiveStartAdmission,
}
pub struct AppInstallationOperationRequest {
    command: Command,
    response: mpsc::Sender<Result<Reply>>,
}
impl std::fmt::Debug for AppInstallationOperationRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppInstallationOperationRequest")
            .finish_non_exhaustive()
    }
}
pub enum Command {
    Public(public_ops::PublicCommand),
    Consent(deployment_consent::ConsentCommand),
    Replay {
        owner: String,
        request_id: String,
        digest: String,
        budget: AppOperationBudget,
    },
    Begin {
        owner: String,
        request_id: String,
        candidate: VerifiedInstallCandidate,
        budget: AppOperationBudget,
    },
    Claim {
        owner: String,
        request_id: String,
        attempt: String,
        budget: AppOperationBudget,
    },
    Verify {
        admission: Arc<ApprovedFirstInstall>,
        budget: AppOperationBudget,
    },
    Commit {
        admission: Arc<ApprovedFirstInstall>,
        health: FirstInstallHealth,
        budget: AppOperationBudget,
        #[cfg(any(test, feature = "test-support"))]
        fault: Option<CommitTestFault>,
    },
    Finish {
        admission: Arc<ApprovedFirstInstall>,
        cancelled: bool,
        failure: String,
        budget: AppOperationBudget,
    },
    Cancel {
        owner: String,
        request_id: String,
        budget: AppOperationBudget,
    },
}
pub enum Reply {
    Review(InstallReviewDisposition),
    Operation(InstallOperation),
    Approved(ApprovedFirstInstall),
    Committed(FirstInstallCommitted),
    Consent(DeploymentConsent),
    Done,
}
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
pub struct CommitTestFault {
    pub fail_reconciliation: bool,
}
pub fn initialize(connection: &Connection) -> std::result::Result<(), DaemonError> {
    store::initialize(connection)
        .and_then(|()| deployment_consent::initialize(connection))
        .map_err(|_| DaemonError::LocalTransport {
            operation: "durable_state.first_app_install",
            message: "App installation operation schema could not be initialized".into(),
        })
}
/// Unknown COMMIT fences the same writer using its existing fatal disposition;
/// no ordinary queued write may continue after irreconcilable uncertainty.
pub fn execute(
    connection: &mut Connection,
    request: AppInstallationOperationRequest,
) -> super::app_event_delivery::WriterDisposition {
    let result = transitions::apply(connection, request.command);
    let disposition = if matches!(&result, Err(InstallOperationError::CommitUnknown)) {
        super::app_event_delivery::WriterDisposition::Stop
    } else {
        super::app_event_delivery::WriterDisposition::Continue
    };
    let _ = request.response.send(result);
    disposition
}

mod authority;
mod registration;
