//! Local developer publisher trust shares the kernel's existing durable writer.
//! The caller authenticates ownership and obtains an exact policy/user decision;
//! this internal API does not turn package claims into an enrollment decision.

#[cfg(any(test, feature = "test-support"))]
use chariox_app_runtime::publisher_trust::PublisherTrustEntry;
use std::sync::mpsc;

use chariox_app_package::TrustedPublisher;
use chariox_app_runtime::publisher_trust::{
    PublisherTrustError, PublisherTrustRegistry, TrustDecision, TrustDecisionReceipt,
    TrustedPublisherSnapshot,
};
use rusqlite::Connection;

use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::error::DaemonError;
use crate::runtime::app_operation_budget::AppOperationBudget;

/// The trust decision of a publisher key the kernel pinned itself for a built-in App.
pub const BUILTIN_PIN_AUTHORITY: &str = "kernel_builtin_pin";

#[derive(Debug, thiserror::Error)]
pub enum AppPublisherError {
    #[error(transparent)]
    Trust(#[from] PublisherTrustError),
    #[error(transparent)]
    Storage(#[from] DaemonError),
}

/// Kernel-only, never deserialized from App code or treated as human approval.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AppPublisherMutation {
    BindPersonalIdentity {
        scope: String,
        owner_requested_recovery: bool,
        public_key: [u8; 32],
    },
    BindDevIdentity {
        public_key: [u8; 32],
    },
    Enroll {
        publisher: TrustedPublisher,
        expected_revision: u64,
        decision: TrustDecision,
        now_ms: u64,
    },
    #[cfg(any(test, feature = "test-support"))]
    Revoke {
        publisher_id: String,
        key_id: String,
        expected_revision: u64,
        decision: TrustDecision,
        now_ms: u64,
    },
}

pub struct AppPublisherRequest {
    pub owner_id: String,
    pub mutation: AppPublisherMutation,
    pub budget: AppOperationBudget,
    pub response: mpsc::Sender<Result<TrustDecisionReceipt, PublisherTrustError>>,
}
impl std::fmt::Debug for AppPublisherRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppPublisherRequest")
            .finish_non_exhaustive()
    }
}

impl DurableKernelStateStore {
    /// Blocking completion means the exact decision transaction committed, not
    /// merely that it entered the queue. Retain caller admission until return.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mutate_app_publisher(
        &self,
        trusted_owner: &str,
        mutation: AppPublisherMutation,
    ) -> Result<TrustDecisionReceipt, AppPublisherError> {
        self.mutate_app_publisher_with_budget(
            trusted_owner,
            mutation,
            AppOperationBudget::from_supervisor(|| false),
        )
    }

    /// The retained operation supplies its original cancellation and deadline.
    /// Writer queueing cannot extend that admission or invent a new decision.
    pub fn mutate_app_publisher_with_budget(
        &self,
        trusted_owner: &str,
        mutation: AppPublisherMutation,
        budget: AppOperationBudget,
    ) -> Result<TrustDecisionReceipt, AppPublisherError> {
        validate_owner(trusted_owner)?;
        budget.check().map_err(|_| PublisherTrustError::Stopped)?;
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppPublisher(Box::new(
                AppPublisherRequest {
                    owner_id: trusted_owner.to_owned(),
                    mutation,
                    budget,
                    response,
                },
            )))?;
        let result = crate::durable_state::await_writer_response(receiver).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "durable_state.await_write",
                message: error.to_string(),
            }
        })?;
        Ok(result?)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn list_app_publishers(
        &self,
        trusted_owner: &str,
    ) -> Result<Vec<PublisherTrustEntry>, AppPublisherError> {
        validate_owner(trusted_owner)?;
        self.require_writer_healthy()?;
        let mut connection = self.lock_connection("durable_state.list_app_publishers")?;
        let entries = PublisherTrustRegistry::new(&mut connection).list(trusted_owner)?;
        self.require_writer_healthy()?;
        Ok(entries)
    }

    /// Whether the installation's active release is signed by a publisher key the kernel
    /// pinned itself for a built-in App: the trusted tier the kernel decides from the
    /// publisher signature, never something an App or client can claim.
    pub fn app_installation_is_kernel_pinned(
        &self,
        trusted_owner: &str,
        installation_id: &str,
    ) -> Result<bool, DaemonError> {
        validate_owner(trusted_owner).map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.app_installation_is_kernel_pinned",
            message: error.to_string(),
        })?;
        self.require_writer_healthy()?;
        let mut connection =
            self.lock_connection("durable_state.app_installation_is_kernel_pinned")?;
        let Ok(binding) =
            chariox_app_runtime::installation::InstallationRegistry::new(&mut connection)
                .active_trust(trusted_owner, installation_id)
        else {
            return Ok(false);
        };
        let Ok(entry) = PublisherTrustRegistry::new(&mut connection).get(
            trusted_owner,
            binding.publisher_id(),
            binding.key_id(),
        ) else {
            return Ok(false);
        };
        Ok(entry.enrolled && entry.decision.authority_ref == BUILTIN_PIN_AUTHORITY)
    }

    /// Verification input only. The installer must recheck this snapshot in the
    /// existing writer transaction before publishing an installation stage.
    pub fn trusted_app_publisher(
        &self,
        trusted_owner: &str,
        publisher_id: &str,
        key_id: &str,
    ) -> Result<TrustedPublisherSnapshot, AppPublisherError> {
        validate_owner(trusted_owner)?;
        self.require_writer_healthy()?;
        let mut connection = self.lock_connection("durable_state.read_app_publisher")?;
        let snapshot = PublisherTrustRegistry::new(&mut connection).trusted_publisher(
            trusted_owner,
            publisher_id,
            key_id,
        )?;
        self.require_writer_healthy()?;
        Ok(snapshot)
    }
}

pub fn initialize(connection: &mut Connection) -> Result<(), DaemonError> {
    PublisherTrustRegistry::new(connection)
        .initialize()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "durable_state.migrate_app_publishers",
            message: error.to_string(),
        })
}

pub fn execute(connection: &mut Connection, request: AppPublisherRequest) {
    // Run between ordinary batches. Conflicts roll back only this decision;
    // earlier unrelated writes have already completed their normal transaction.
    let AppPublisherRequest {
        owner_id,
        mutation,
        budget,
        response,
    } = request;
    let mut registry = PublisherTrustRegistry::new(connection);
    let check = || budget.check().map_err(|_| PublisherTrustError::Stopped);
    let result = match mutation {
        AppPublisherMutation::BindPersonalIdentity {
            scope,
            public_key,
            owner_requested_recovery,
        } => check().and_then(|_| {
            registry.bind_personal_identity(
                &owner_id,
                &scope,
                public_key,
                owner_requested_recovery,
                crate::session::unix_epoch_ms(),
            )
        }),
        AppPublisherMutation::BindDevIdentity { public_key } => {
            check().and_then(|_| registry.bind_dev_identity(&owner_id, public_key))
        }
        AppPublisherMutation::Enroll {
            publisher,
            expected_revision,
            decision,
            now_ms,
        } => registry.enroll_guarded(
            &owner_id,
            &publisher,
            expected_revision,
            &decision,
            now_ms,
            check,
        ),
        #[cfg(any(test, feature = "test-support"))]
        AppPublisherMutation::Revoke {
            publisher_id,
            key_id,
            expected_revision,
            decision,
            now_ms,
        } => registry.revoke_guarded(
            &owner_id,
            &publisher_id,
            &key_id,
            expected_revision,
            &decision,
            now_ms,
            check,
        ),
    };
    let _ = response.send(result);
}

fn validate_owner(owner: &str) -> Result<(), PublisherTrustError> {
    if owner.trim().is_empty() || owner.len() > 128 || owner.chars().any(char::is_control) {
        return Err(PublisherTrustError::Invalid);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
