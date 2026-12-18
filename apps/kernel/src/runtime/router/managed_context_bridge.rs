use std::time::Duration;

use chariox_relay::protocol::RelayCallerIdentity;

use crate::error::DaemonError;
use crate::managed_context::cloud_completion::{
    complete_disposable_managed_context_import, complete_managed_context_import,
    context_manifest_digest, validate_disposable_worker_completion_binding,
    validate_managed_context_completion_binding,
};
use crate::managed_context::event_connections::ManagedContextEventConnectionImportTarget;
use crate::managed_context::package::{
    apply_managed_context_package, release_unregistered_managed_context_projects,
    retain_managed_context_projects, rollback_managed_context_package_application,
    rollback_persisted_managed_context_publication, ManagedContextGitCredentialImportTarget,
    ManagedContextImportedKernelContext, ManagedContextPackageApplicationRequest,
    ManagedContextPackageBinding, ManagedContextPackageImportReceipt,
    ManagedContextPackageImportRequest, ManagedContextProviderAccountImportTarget,
};
use crate::managed_context::transfer::{
    ArmManagedContextTransfer, ManagedContextImportClaim, ManagedContextTransferCaller,
    ManagedContextTransferChunk, ManagedContextTransferPhase, ManagedContextTransferStatus,
    ManagedContextTransferStore, MAX_TRANSFER_CHUNK_BYTES,
};
use crate::runtime::state::{ManagedContextRegistrationFailure, RetainedProjects};
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE;
use crate::transport::relay_peer::{
    RelayManagedContextCapability, RelayManagedContextImportReceipt,
    RelayManagedContextImportedProject, RelayManagedContextImportedRepository,
    RelayManagedContextTransferPhase, RelayManagedContextTransferStatus,
    RelayManagedDevelopmentContextImportReceipt, RelayManagedKernelContextImportReceipt,
    RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
};

use super::CommandRouter;

const TRANSFER_TTL: Duration = Duration::from_secs(30 * 60);

struct AuthorizedManagedContextCaller {
    plan: crate::managed_context::package::ManagedContextPlanBinding,
}

pub(crate) struct RelayManagedContextArmRequest {
    pub identity: RelayCallerIdentity,
    pub source_kernel_id: String,
    pub plan: crate::managed_context::package::ManagedContextPlanBinding,
    pub target_environment_id: String,
    pub destination: Option<crate::managed_context::owner_managed::OwnerManagedDestination>,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub capability: String,
    pub archive_sha256: String,
    pub archive_size_bytes: u64,
}

pub(crate) struct RelayManagedContextChunkRequest {
    pub identity: RelayCallerIdentity,
    pub source_kernel_id: String,
    pub transfer_id: String,
    pub capability: String,
    pub offset: u64,
    pub bytes: Vec<u8>,
    pub chunk_sha256: String,
}

impl CommandRouter {
    async fn transfer_io<T: Send + 'static>(
        &self,
        task: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
    ) -> Result<T, DaemonError> {
        let operation = self.runtime_state.begin_file_operation()?;
        run_blocking(move || {
            let _operation = operation;
            task()
        })
        .await
    }

    async fn import_io<T: Send + 'static>(
        &self,
        task: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
    ) -> Result<T, DaemonError> {
        let operation = self.runtime_state.begin_file_operation()?;
        run_import_blocking(move || {
            let _operation = operation;
            task()
        })
        .await
    }
    #[cfg(test)]
    pub(crate) async fn relay_arm_managed_context_import(
        &self,
        request: RelayManagedContextArmRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.relay_arm_managed_context_import_with_home_caller(request, None)
            .await
    }

    pub(crate) async fn relay_arm_managed_context_import_with_home_caller(
        &self,
        request: RelayManagedContextArmRequest,
        disposable_home_caller: Option<&crate::config::LeaseWorkerHomeCaller>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let RelayManagedContextArmRequest {
            identity,
            source_kernel_id,
            plan,
            target_environment_id,
            destination,
            target_kernel_id,
            target_key_thumbprint,
            capability,
            archive_sha256,
            archive_size_bytes,
        } = request;
        crate::managed_context::owner_managed::validate_destination_binding(
            &target_environment_id,
            destination.as_ref(),
            &target_kernel_id,
        )?;
        if destination != plan.destination {
            return Err(managed_context_authorization_error(
                "owner destination does not match the context plan",
            ));
        }
        let caller = managed_context_transfer_caller(
            self,
            &identity,
            &source_kernel_id,
            disposable_home_caller,
        )?;
        if caller.target_destination != destination
            || caller.target_kernel_id != target_kernel_id
            || caller.target_key_thumbprint != target_key_thumbprint
        {
            return Err(managed_context_authorization_error(
                "context destination does not match the enrolled encrypted target",
            ));
        }
        let plan = if let Some(owner_destination) = destination.as_ref() {
            crate::managed_context::owner_managed::authorize_import_ticket(
                &self.config_projection.snapshot(),
                &identity,
                &source_kernel_id,
                &plan,
                owner_destination,
            )
            .await?;
            plan
        } else if self.managed_kernel_registration.is_some() {
            let authorization = managed_context_caller(self, &identity, &source_kernel_id)?;
            if authorization.plan.context_id != plan.context_id
                || authorization.plan.plan_digest != plan.plan_digest
            {
                return Err(managed_context_authorization_error(
                    "managed context selection does not match the Cloud launch plan",
                ));
            }
            authorization.plan
        } else {
            crate::managed_context::package::validate_plan_binding(&plan)?;
            plan
        };
        let config = self.config_projection.snapshot();
        if caller
            .target_environment_id
            .as_deref()
            .is_some_and(|expected| expected != target_environment_id)
            || caller.target_kernel_id != target_kernel_id
            || caller.target_key_thumbprint != target_key_thumbprint
        {
            return Err(managed_context_authorization_error(
                "managed context target or owner binding does not match",
            ));
        }
        let destination_parent = if plan.destination.is_some() {
            crate::managed_context::owner_managed::target_context_parent()?
        } else {
            config
                .durable_state_path()
                .parent()
                .map(|root| root.join("managed-context-workspaces"))
                .ok_or_else(|| managed_context_error("managed context destination has no parent"))?
        };
        let now_ms = crate::session::unix_epoch_ms();
        let expires_at_ms = now_ms.saturating_add(TRANSFER_TTL.as_millis() as u64);
        let store = self.managed_context_transfers.clone();
        let armed = self
            .transfer_io(move || {
                store.arm(
                    ArmManagedContextTransfer {
                        plan,
                        target_environment_id,
                        target_kernel_id,
                        target_key_thumbprint,
                        source_kernel_id: caller.kernel_id,
                        source_key_thumbprint: caller.key_thumbprint,
                        owner_user_id: caller.owner_user_id,
                        realm_id: caller.realm_id,
                        capability,
                        archive_sha256,
                        archive_size_bytes,
                        destination_parent,
                        expires_at_ms,
                    },
                    now_ms,
                )
            })
            .await?;
        Ok(RelayPeerResponse::ManagedContextImportArmed {
            transfer_id: armed.transfer_id,
            capability: RelayManagedContextCapability::new(armed.capability),
            expires_at_ms: armed.expires_at_ms,
            max_chunk_bytes: MAX_TRANSFER_CHUNK_BYTES,
            relay_peer_protocol_version: RELAY_PEER_PROTOCOL_VERSION,
        })
    }

    #[allow(dead_code)] // Retain the scoped relay import admission path from the merged dependency.
    pub(crate) async fn relay_begin_managed_context_import(
        &self,
        identity: RelayCallerIdentity,
        source_kernel_id: String,
        transfer_id: String,
        capability: String,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.relay_begin_managed_context_import_with_home_caller(
            identity,
            source_kernel_id,
            transfer_id,
            capability,
            None,
        )
        .await
    }

    pub(crate) async fn relay_begin_managed_context_import_with_home_caller(
        &self,
        identity: RelayCallerIdentity,
        source_kernel_id: String,
        transfer_id: String,
        capability: String,
        disposable_home_caller: Option<&crate::config::LeaseWorkerHomeCaller>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let caller = managed_context_transfer_caller(
            self,
            &identity,
            &source_kernel_id,
            disposable_home_caller,
        )?;
        let store = self.managed_context_transfers.clone();
        let status = self
            .transfer_io(move || {
                store.begin(
                    &transfer_id,
                    &capability,
                    &caller,
                    crate::session::unix_epoch_ms(),
                )
            })
            .await?;
        relay_status_response(status)
    }

    #[allow(dead_code)] // Retain the scoped relay import admission path from the merged dependency.
    pub(crate) async fn relay_upload_managed_context_chunk(
        &self,
        request: RelayManagedContextChunkRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.relay_upload_managed_context_chunk_with_home_caller(request, None)
            .await
    }

    pub(crate) async fn relay_upload_managed_context_chunk_with_home_caller(
        &self,
        request: RelayManagedContextChunkRequest,
        disposable_home_caller: Option<&crate::config::LeaseWorkerHomeCaller>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let RelayManagedContextChunkRequest {
            identity,
            source_kernel_id,
            transfer_id,
            capability,
            offset,
            bytes,
            chunk_sha256,
        } = request;
        let caller = managed_context_transfer_caller(
            self,
            &identity,
            &source_kernel_id,
            disposable_home_caller,
        )?;
        let store = self.managed_context_transfers.clone();
        let status = self
            .transfer_io(move || {
                store.upload_chunk(
                    &transfer_id,
                    &capability,
                    &caller,
                    ManagedContextTransferChunk {
                        offset,
                        bytes: &bytes,
                        sha256: &chunk_sha256,
                    },
                    crate::session::unix_epoch_ms(),
                )
            })
            .await?;
        relay_status_response(status)
    }

    #[allow(dead_code)] // Retain the scoped relay import admission path from the merged dependency.
    pub(crate) async fn relay_get_managed_context_import_status(
        &self,
        identity: RelayCallerIdentity,
        source_kernel_id: String,
        transfer_id: String,
        capability: String,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.relay_get_managed_context_import_status_with_home_caller(
            identity,
            source_kernel_id,
            transfer_id,
            capability,
            None,
        )
        .await
    }

    pub(crate) async fn relay_get_managed_context_import_status_with_home_caller(
        &self,
        identity: RelayCallerIdentity,
        source_kernel_id: String,
        transfer_id: String,
        capability: String,
        disposable_home_caller: Option<&crate::config::LeaseWorkerHomeCaller>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let caller = managed_context_transfer_caller(
            self,
            &identity,
            &source_kernel_id,
            disposable_home_caller,
        )?;
        let store = self.managed_context_transfers.clone();
        let status = self
            .transfer_io(move || {
                store.get_status(
                    &transfer_id,
                    &capability,
                    &caller,
                    crate::session::unix_epoch_ms(),
                )
            })
            .await?;
        relay_status_response(status)
    }

    #[allow(dead_code)] // Retain the scoped relay import admission path from the merged dependency.
    pub(crate) async fn relay_finalize_managed_context_import(
        &self,
        identity: RelayCallerIdentity,
        source_kernel_id: String,
        transfer_id: String,
        capability: String,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.relay_finalize_managed_context_import_with_home_caller(
            identity,
            source_kernel_id,
            transfer_id,
            capability,
            None,
        )
        .await
    }

    pub(crate) async fn relay_finalize_managed_context_import_with_home_caller(
        &self,
        identity: RelayCallerIdentity,
        source_kernel_id: String,
        transfer_id: String,
        capability: String,
        disposable_home_caller: Option<&crate::config::LeaseWorkerHomeCaller>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let caller = managed_context_transfer_caller(
            self,
            &identity,
            &source_kernel_id,
            disposable_home_caller,
        )?;
        // Keep the transfer busy through the Cloud receipt and publication,
        // including gaps between its blocking disk operations.
        let _transfer = self.runtime_state.begin_file_operation()?;
        let registration = self.managed_kernel_registration.clone();
        let completion_config = self.config_projection.snapshot();
        let provider_account_target = ManagedContextProviderAccountImportTarget {
            registry: self.provider_account_profiles.clone(),
            owner_user_id: crate::account_profile::provider_account_authority_owner_user_id(
                &completion_config,
                &caller.owner_user_id,
            ),
            config: completion_config.clone(),
        };
        let event_connection_target = ManagedContextEventConnectionImportTarget::new(
            self.runtime_state.event_connection_registry().clone(),
            &completion_config,
            &caller.owner_user_id,
        );
        let store = self.managed_context_transfers.clone();
        let claim_store = store.clone();
        let claim_transfer_id = transfer_id.clone();
        let claim_capability = capability.clone();
        let claim_caller = caller.clone();
        let ready = self
            .transfer_io(move || {
                claim_store.prepare_and_claim_import(
                    &claim_transfer_id,
                    &claim_capability,
                    &claim_caller,
                    crate::session::unix_epoch_ms(),
                )
            })
            .await?;
        let ready = match ready {
            ManagedContextImportClaim::Claimed(ready) => ready,
            ManagedContextImportClaim::InProgress(status)
            | ManagedContextImportClaim::Terminal(status) => return relay_status_response(status),
        };

        let completion_plan = ready.plan.clone();
        let git_credential_target: Result<
            Option<ManagedContextGitCredentialImportTarget>,
            DaemonError,
        > = (|| {
            if matches!(
                completion_plan.git_credentials,
                crate::managed_context::package::ManagedContextGitCredentialSelection::None
            ) {
                return Ok(None);
            }
            let git_credential_home = std::env::var_os("CHARIOX_MANAGED_PROVIDER_HOME")
                .or_else(|| std::env::var_os("HOME"))
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
                .ok_or_else(|| {
                    managed_context_authorization_error(
                        "target kernel HOME is unavailable for Git credential transfer",
                    )
                })?;
            Ok(Some(ManagedContextGitCredentialImportTarget {
                command_context:
                    crate::managed_context::scm::GitCredentialCommandContext::managed_target(
                        git_credential_home,
                    )?,
            }))
        })();
        let git_credential_target = match git_credential_target {
            Ok(target) => target,
            Err(error) => {
                let release_store = store.clone();
                let release_transfer_id = transfer_id.clone();
                self.transfer_io(move || release_store.release_import(&release_transfer_id))
                    .await?;
                return Err(error);
            }
        };

        let target_private_key = self.relay_private_key();
        let target_environment_id = ready.target_environment_id.clone();
        let early_terminal_error = if completion_plan.destination.is_some() {
            crate::managed_context::owner_managed::validate_destination_binding(
                &target_environment_id,
                completion_plan.destination.as_ref(),
                &ready.target_kernel_id,
            )
            .err()
        } else if let Some(registration) = registration.as_ref() {
            validate_managed_context_completion_binding(
                &completion_config,
                registration,
                &completion_plan,
            )
            .err()
        } else {
            validate_disposable_worker_completion_binding(
                &completion_config,
                &target_environment_id,
                &ready.target_kernel_id,
                &ready.target_key_thumbprint,
                &completion_plan,
            )
            .err()
        };
        if let Some(error) = early_terminal_error {
            let rollback_request = ManagedContextPackageImportRequest {
                package_path: ready.archive_path.clone(),
                expected_package_sha256: ready.archive_sha256.clone(),
                expected_binding: ManagedContextPackageBinding {
                    plan: ready.plan.clone(),
                    target_environment_id: ready.target_environment_id.clone(),
                    source_kernel_id: ready.source_kernel_id.clone(),
                    source_key_thumbprint: ready.source_key_thumbprint.clone(),
                    target_kernel_id: ready.target_kernel_id.clone(),
                    target_key_thumbprint: ready.target_key_thumbprint.clone(),
                },
            };
            let rollback_private_key = target_private_key.clone();
            let rollback_provider_account_target = provider_account_target.clone();
            let rollback_git_credential_target = git_credential_target.clone();
            let rollback_development_root = ready.destination_root.clone();
            if let Err(rollback_error) = self
                .import_io(move || {
                    rollback_persisted_managed_context_publication(
                        rollback_request,
                        &rollback_development_root,
                        &rollback_private_key,
                        Some(&rollback_provider_account_target),
                        rollback_git_credential_target.as_ref(),
                    )
                })
                .await
            {
                let release_store = store.clone();
                let release_transfer_id = transfer_id.clone();
                let _ = self
                    .transfer_io(move || release_store.release_import(&release_transfer_id))
                    .await;
                return Err(managed_context_unavailable(format!(
                    "roll back recovered managed context publication: {rollback_error}"
                )));
            }
            return Err(retire_terminal_import(store.clone(), transfer_id.clone(), error).await);
        }
        let rollback_private_key = target_private_key.clone();
        let import_provider_account_target = provider_account_target.clone();
        let import_git_credential_target = git_credential_target.clone();
        let import_event_connection_target = event_connection_target.clone();
        let environment_target = Some(completion_config.clone());
        let imported = self
            .import_io(move || {
                apply_managed_context_package(ManagedContextPackageApplicationRequest {
                    transfer_id: ready.transfer_id,
                    package_path: ready.archive_path,
                    expected_package_sha256: ready.archive_sha256,
                    expected_binding: ManagedContextPackageBinding {
                        plan: ready.plan,
                        target_environment_id: ready.target_environment_id,
                        source_kernel_id: ready.source_kernel_id,
                        source_key_thumbprint: ready.source_key_thumbprint,
                        target_kernel_id: ready.target_kernel_id,
                        target_key_thumbprint: ready.target_key_thumbprint,
                    },
                    development_destination_root: ready.destination_root,
                    target_private_key,
                    context_import_target: environment_target,
                    provider_account_target: Some(import_provider_account_target),
                    git_credential_target: import_git_credential_target,
                    event_connection_target: Some(import_event_connection_target),
                })
            })
            .await;
        let receipt = match imported {
            Ok(receipt) => receipt,
            Err(import_error) => {
                let (failure_code, retryable) = managed_context_failure_policy(&import_error);
                let failure_store = store.clone();
                let failure_transfer_id = transfer_id.clone();
                if retryable {
                    self.transfer_io(move || failure_store.release_import(&failure_transfer_id))
                        .await?;
                } else {
                    self.transfer_io(move || {
                        failure_store.retire_import(
                            &failure_transfer_id,
                            failure_code,
                            crate::session::unix_epoch_ms(),
                        )
                    })
                    .await?;
                }
                return Err(import_error);
            }
        };
        let receipt_json = match serde_json::to_string(&receipt) {
            Ok(receipt_json) => receipt_json,
            Err(error) => {
                let release_store = store.clone();
                let release_transfer_id = transfer_id.clone();
                self.transfer_io(move || release_store.release_import(&release_transfer_id))
                    .await?;
                return Err(managed_context_error(format!(
                    "serialize managed context import receipt: {error}"
                )));
            }
        };
        let manifest_digest = match context_manifest_digest(&receipt_json) {
            Ok(digest) => digest,
            Err(error) => {
                let release_store = store.clone();
                let release_transfer_id = transfer_id.clone();
                self.transfer_io(move || release_store.release_import(&release_transfer_id))
                    .await?;
                return Err(error);
            }
        };
        // The retention record goes down before any Project is registered, so a Project
        // can never be published without it. When it cannot be written, nothing is
        // registered and nothing is removed: the retry applies the package again.
        let retention_receipt = receipt.clone();
        let retention = self
            .import_io(move || retain_managed_context_projects(&retention_receipt))
            .await;
        let launch_target = match retention
            .map_err(|error| {
                managed_context_unavailable(format!("retain copied Projects' files: {error}"))
            })
            .and_then(|()| store.launch_target_for_import_receipt(&transfer_id, &receipt))
        {
            Ok(target) => target,
            Err(error) => {
                let release_store = store.clone();
                let release_transfer_id = transfer_id.clone();
                self.transfer_io(move || release_store.release_import(&release_transfer_id))
                    .await?;
                return Err(error);
            }
        };
        let project_names = receipt.development.project_names();
        let launch_target = self
            .runtime_state
            .ensure_managed_context_project_with_names(
                &launch_target,
                &project_names,
                &caller.owner_user_id,
            )
            .map(|()| launch_target);
        let launch_target = match launch_target {
            Ok(target) => target,
            Err(ManagedContextRegistrationFailure::ProjectsRetained(retained)) => {
                let RetainedProjects {
                    error: retained_error,
                    projects,
                } = *retained;
                // A registered Project still points at the copied files: they stay,
                // whatever later removes the rest of this transfer. A retry applies
                // the package again, recovers the publication with the work done in
                // it and finds those Projects already registered. The Projects that
                // are not registered lose their record; a failure to lift it only
                // keeps their files for the retry.
                let release_receipt = receipt.clone();
                let released = self
                    .import_io(move || {
                        release_unregistered_managed_context_projects(&release_receipt, &projects)
                    })
                    .await;
                let release_store = store.clone();
                let release_transfer_id = transfer_id.clone();
                self.transfer_io(move || release_store.release_import(&release_transfer_id))
                    .await?;
                if let Err(release_error) = released {
                    return Err(managed_context_unavailable(format!(
                        "{retained_error}; release unregistered Projects' files: {release_error}"
                    )));
                }
                return Err(retained_error);
            }
            Err(ManagedContextRegistrationFailure::RolledBack(publication_error)) => {
                let rollback_receipt = receipt.clone();
                let rollback_provider_account_target = provider_account_target.clone();
                let rollback_git_credential_target = git_credential_target.clone();
                let rollback_event_connection_target = event_connection_target.clone();
                let rollback_context_id = completion_plan.context_id.clone();
                if let Err(rollback_error) = self
                    .import_io(move || {
                        // No Project points at the files any more: lift the record so the
                        // rollback removes them. While it stays, they are kept.
                        release_unregistered_managed_context_projects(&rollback_receipt, &[])?;
                        rollback_managed_context_package_application(
                            &rollback_receipt,
                            &rollback_private_key,
                            Some(&rollback_provider_account_target),
                            rollback_git_credential_target.as_ref(),
                            Some(&rollback_event_connection_target),
                        )?;
                        crate::managed_context::target_vault::rollback_seed_created_target_vault_for_context(
                            &rollback_provider_account_target.config,
                            &rollback_context_id,
                        )
                    })
                    .await
                {
                    let release_store = store.clone();
                    let release_transfer_id = transfer_id.clone();
                    let _ = self
                        .transfer_io(move || release_store.release_import(&release_transfer_id))
                        .await;
                    return Err(managed_context_unavailable(format!(
                        "{publication_error}; roll back managed context package: {rollback_error}"
                    )));
                }
                return Err(retire_terminal_import(
                    store.clone(),
                    transfer_id.clone(),
                    publication_error,
                )
                .await);
            }
        };
        let completion = if completion_plan.destination.is_some() {
            Ok(())
        } else if let Some(registration) = registration.as_ref() {
            complete_managed_context_import(
                &completion_config,
                registration,
                &completion_plan,
                &manifest_digest,
            )
            .await
        } else {
            complete_disposable_managed_context_import(
                &completion_config,
                &target_environment_id,
                &completion_plan,
                &manifest_digest,
            )
            .await
        };
        #[cfg(test)]
        let completion = if crate::managed_context::development::retention_faults::REJECT_COMPLETION
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            Err(DaemonError::ManagedContext {
                code: "managed_context_rejected",
                operation: "managed context completion",
                message: "injected completion rejection".into(),
                retryable: false,
            })
        } else {
            completion
        };
        if let Err(completion_error) = completion {
            let (_, retryable) = managed_context_failure_policy(&completion_error);
            let failure_store = store.clone();
            let failure_transfer_id = transfer_id.clone();
            if retryable {
                let _ = self
                    .transfer_io(move || failure_store.release_import(&failure_transfer_id))
                    .await;
            } else {
                // The Project record goes first: its files are never removed while it
                // stays registered, and a Project that cannot be taken back keeps them.
                if let Err(project_rollback_error) = self
                    .runtime_state
                    .remove_managed_context_project(&launch_target, &caller.owner_user_id)
                {
                    let _ =
                        run_blocking(move || failure_store.release_import(&failure_transfer_id))
                            .await;
                    return Err(managed_context_unavailable(format!(
                        "roll back rejected managed context Project: {project_rollback_error}"
                    )));
                }
                let rollback_receipt = receipt.clone();
                let rollback_provider_account_target = provider_account_target.clone();
                let rollback_git_credential_target = git_credential_target.clone();
                let rollback_event_connection_target = event_connection_target.clone();
                let rollback_context_id = completion_plan.context_id.clone();
                if let Err(rollback_error) = self
                    .import_io(move || {
                        release_unregistered_managed_context_projects(&rollback_receipt, &[])?;
                        rollback_managed_context_package_application(
                            &rollback_receipt,
                            &rollback_private_key,
                            Some(&rollback_provider_account_target),
                            rollback_git_credential_target.as_ref(),
                            Some(&rollback_event_connection_target),
                        )?;
                        crate::managed_context::target_vault::rollback_seed_created_target_vault_for_context(
                            &rollback_provider_account_target.config,
                            &rollback_context_id,
                        )
                    })
                    .await
                {
                    let _ = self
                        .transfer_io(move || failure_store.release_import(&failure_transfer_id))
                        .await;
                    return Err(managed_context_unavailable(format!(
                        "roll back rejected managed context import: {rollback_error}"
                    )));
                }

                return Err(retire_terminal_import(
                    store.clone(),
                    transfer_id.clone(),
                    completion_error,
                )
                .await);
            }
            return Err(completion_error);
        }
        let commit_store = store.clone();
        let commit_transfer_id = transfer_id.clone();
        if let Err(commit_error) = run_blocking(move || {
            commit_store.commit_import(
                &commit_transfer_id,
                &receipt_json,
                crate::session::unix_epoch_ms(),
            )
        })
        .await
        {
            let release_store = store.clone();
            let release_transfer_id = transfer_id.clone();
            if let Err(release_error) = self
                .transfer_io(move || release_store.release_import(&release_transfer_id))
                .await
            {
                return Err(managed_context_error(format!(
                    "{commit_error}; release import claim: {release_error}"
                )));
            }
            return Err(commit_error);
        }
        crate::managed_context::target_vault::finish_seed_created_target_vault(
            &provider_account_target.config,
            &completion_plan.context_id,
        );
        if matches!(
            receipt.event_connections,
            crate::managed_context::package::ManagedContextImportedEventConnections::Selected { .. }
        ) {
            // A ledger row left behind only keeps the records; no rollback of
            // this committed transfer runs any more.
            let completed_target = event_connection_target.clone();
            let completed_transfer_id = transfer_id.clone();
            if let Err(error) = self
                .transfer_io(move || {
                    crate::managed_context::event_connections::complete(
                        &completed_target,
                        &completed_transfer_id,
                    )
                })
                .await
            {
                tracing::warn!(%error, "complete imported event connections");
            }
        }

        // Imported profiles start `unknown`, which admits no new work. Refresh
        // native observations independently. Setup-token profiles require an
        // explicit user Refresh; importing must not start a paid model turn.
        if let crate::managed_context::package::ManagedContextImportedProviderAccounts::Selected {
            accounts,
            ..
        } = &receipt.provider_accounts
        {
            for account in accounts {
                let registry = provider_account_target.registry.clone();
                let owner_user_id = provider_account_target.owner_user_id.clone();
                let (provider, profile_id) = (account.provider.clone(), account.profile_id.clone());
                let runtime_state = self.runtime_state.clone();
                tokio::spawn(async move {
                    let config = runtime_state.config_snapshot().await;
                    let refreshed = tokio::task::spawn_blocking(move || {
                        crate::local::provider_requests::refresh_provider_account_profile_with_config(
                            &registry,
                            &owner_user_id,
                            &provider,
                            &profile_id,
                            &config,
                        )
                        .map_err(|error| (provider, profile_id, error))
                    })
                    .await;
                    // A failed refresh may still have recorded an error state; announce
                    // every settled refresh.
                    if let Ok(Err((provider, profile_id, error))) = refreshed {
                        tracing::warn!(%provider, %profile_id, %error, "refresh imported provider profile");
                    }
                    runtime_state
                        .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                        .await;
                    runtime_state.record_room_list_change();
                });
            }
        }

        // A copied connection starts with only its id, owner and status: read
        // the rest from the event service now, not at the next refresh.
        if let crate::managed_context::package::ManagedContextImportedEventConnections::Selected {
            connections,
        } = &receipt.event_connections
        {
            let created = connections
                .iter()
                .filter(|connection| connection.created)
                .map(|connection| connection.connection_id.clone())
                .collect::<Vec<_>>();
            if !created.is_empty() {
                let router = self.clone();
                let owner_user_id = event_connection_target.owner_user_id.clone();
                tokio::spawn(async move {
                    router
                        .load_imported_event_connections(&owner_user_id, &created)
                        .await;
                });
            }
        }

        if receipt.destination.is_some() {
            // MP-08/MP-11: target readiness must re-probe its own profiles.
            self.runtime_state
                .with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                .await;
            self.runtime_state.record_room_list_change();
        }
        let final_store = store;
        let final_status = self
            .transfer_io(move || {
                final_store.get_status(
                    &transfer_id,
                    &capability,
                    &caller,
                    crate::session::unix_epoch_ms(),
                )
            })
            .await?;
        relay_status_response(final_status)
    }
}

fn managed_context_caller(
    router: &CommandRouter,
    identity: &RelayCallerIdentity,
    source_kernel_id: &str,
) -> Result<AuthorizedManagedContextCaller, DaemonError> {
    let caller = managed_context_transfer_caller(router, identity, source_kernel_id, None)?;
    let key_thumbprint = caller.key_thumbprint.clone();
    let registration = router.managed_kernel_registration.as_ref().ok_or_else(|| {
        managed_context_authorization_error(
            "context imports require a confirmed Chariox-managed kernel",
        )
    })?;
    let context_plan = registration.context_plan.as_ref().ok_or_else(|| {
        managed_context_authorization_error(
            "managed kernel registration has no Cloud context authorization",
        )
    })?;
    let source = context_plan.source_binding().ok_or_else(|| {
        managed_context_authorization_error(
            "managed kernel launch plan has no source context selection",
        )
    })?;
    let source_subject_matches = match identity.subject_kind {
        chariox_relay::auth::RelaySubjectKind::Kernel => identity.subject == source.kernel_id,
        chariox_relay::auth::RelaySubjectKind::Machine => identity.subject == source.machine_id,
        _ => false,
    };
    if source.kernel_id != source_kernel_id
        || !source_subject_matches
        || source.key_thumbprint != key_thumbprint
        || source.relay_realm_id != identity.realm_id
        || caller.realm_id != identity.realm_id
    {
        return Err(managed_context_authorization_error(
            "managed context target or owner binding does not match",
        ));
    }
    Ok(AuthorizedManagedContextCaller {
        plan: context_plan.package_binding(),
    })
}

fn managed_context_transfer_caller(
    router: &CommandRouter,
    identity: &RelayCallerIdentity,
    source_kernel_id: &str,
    disposable_home_caller: Option<&crate::config::LeaseWorkerHomeCaller>,
) -> Result<ManagedContextTransferCaller, DaemonError> {
    let owner_user_id = identity.user_id.clone().ok_or_else(|| {
        managed_context_authorization_error(
            "managed context source kernel has no authenticated owner",
        )
    })?;
    let key_thumbprint = identity.public_key_thumbprint.clone().ok_or_else(|| {
        managed_context_authorization_error("managed context source kernel has no bound sender key")
    })?;
    let config = router.config_projection.snapshot();
    let profile = config.cloud_relay.as_ref().ok_or_else(|| {
        managed_context_authorization_error("managed context target has no Cloud relay profile")
    })?;
    let registration = router.managed_kernel_registration.as_ref();
    // MP-08/MP-11: the relay projects ordinary kernels to sender-bound Machine
    // identities. The Cloud ticket separately pins the exact source kernel/key.
    let source_subject_is_eligible = match identity.subject_kind {
        chariox_relay::auth::RelaySubjectKind::Kernel => identity.subject == source_kernel_id,
        chariox_relay::auth::RelaySubjectKind::Machine => !identity.subject.trim().is_empty(),
        _ => false,
    };
    if let Some(registration) = registration {
        if !source_subject_is_eligible
            || registration.kernel_id != config.daemon_id
            || registration.machine_id != config.host_machine_id
            || profile.realm_id != identity.realm_id
            || profile.user_id != owner_user_id
        {
            return Err(managed_context_authorization_error(
                "managed context target or owner binding does not match",
            ));
        }
        return Ok(ManagedContextTransferCaller {
            target_destination: None,
            kernel_id: source_kernel_id.to_string(),
            key_thumbprint,
            owner_user_id,
            realm_id: identity.realm_id.clone(),
            target_environment_id: Some(registration.environment_id.clone()),
            target_kernel_id: registration.kernel_id.clone(),
            target_key_thumbprint: public_key_thumbprint(&config.relay_public_key),
        });
    }

    if disposable_home_caller.is_none()
        && config.kernel_runtime_role == crate::config::KernelRuntimeRole::General
        && profile.kernel_id.as_deref() == Some(config.daemon_id.as_str())
        && profile
            .kernel_credential
            .as_deref()
            .is_some_and(|credential| !credential.is_empty())
        && profile.machine_id.as_deref() == Some(config.host_machine_id.as_str())
        && profile.kernel_public_key_thumbprint.as_deref()
            == Some(public_key_thumbprint(&config.relay_public_key).as_str())
    {
        if !source_subject_is_eligible
            || profile.realm_id != identity.realm_id
            || profile.user_id != owner_user_id
            || identity.expires_at_ms <= crate::session::unix_epoch_ms()
        {
            return Err(managed_context_authorization_error(
                "owner-managed source account, user, realm, key or freshness does not match",
            ));
        }
        return Ok(ManagedContextTransferCaller {
            kernel_id: source_kernel_id.to_string(), key_thumbprint, owner_user_id,
            realm_id: identity.realm_id.clone(), target_environment_id: None,
            target_destination: Some(crate::managed_context::owner_managed::OwnerManagedDestination::OwnerManagedMachine { machine_id: config.host_machine_id.clone(), kernel_id: config.daemon_id.clone() }),
            target_kernel_id: config.daemon_id.clone(), target_key_thumbprint: public_key_thumbprint(&config.relay_public_key),
        });
    }

    let home_caller = match disposable_home_caller {
        Some(home_caller) => home_caller.clone(),
        None => router.enrolled_lease_worker_home_caller()?,
    };
    let source_subject_matches = match identity.subject_kind {
        chariox_relay::auth::RelaySubjectKind::Kernel => identity.subject == home_caller.kernel_id,
        chariox_relay::auth::RelaySubjectKind::Machine => !identity.subject.trim().is_empty(),
        _ => false,
    };
    if source_kernel_id != home_caller.kernel_id
        || !source_subject_matches
        || home_caller.realm_id != identity.realm_id
        || home_caller.user_id != owner_user_id
        || public_key_thumbprint(&home_caller.relay_public_key) != key_thumbprint
    {
        return Err(managed_context_authorization_error(
            "managed context target or owner binding does not match",
        ));
    }
    if profile.realm_id != home_caller.realm_id || profile.user_id != home_caller.user_id {
        return Err(managed_context_authorization_error(
            "managed context target or owner binding does not match",
        ));
    }
    Ok(ManagedContextTransferCaller {
        target_destination: None,
        kernel_id: source_kernel_id.to_string(),
        key_thumbprint,
        owner_user_id,
        realm_id: identity.realm_id.clone(),
        target_environment_id: None,
        target_kernel_id: config.daemon_id,
        target_key_thumbprint: public_key_thumbprint(&config.relay_public_key),
    })
}

fn relay_status_response(
    status: ManagedContextTransferStatus,
) -> Result<RelayPeerResponse, DaemonError> {
    if let Some(code) = status.failure_code {
        return Ok(RelayPeerResponse::ManagedContextImportFailed {
            code,
            retryable: false,
        });
    }
    let receipt = match (
        status.import_receipt_json.as_deref(),
        status.import_receipt_sha256.as_deref(),
    ) {
        (Some(json), Some(receipt_sha256)) => {
            let receipt = serde_json::from_str::<ManagedContextPackageImportReceipt>(json)
                .map_err(|_| managed_context_error("stored import receipt is invalid"))?;
            Some(relay_receipt(receipt, receipt_sha256)?)
        }
        (None, None) => None,
        _ => {
            return Err(managed_context_error(
                "stored import receipt fields are inconsistent",
            ))
        }
    };
    Ok(RelayPeerResponse::ManagedContextImportStatus {
        status: RelayManagedContextTransferStatus {
            transfer_id: status.transfer_id,
            phase: match status.phase {
                ManagedContextTransferPhase::Armed => RelayManagedContextTransferPhase::Armed,
                ManagedContextTransferPhase::Receiving => {
                    RelayManagedContextTransferPhase::Receiving
                }
                ManagedContextTransferPhase::ReadyToImport => {
                    RelayManagedContextTransferPhase::ReadyToImport
                }
                ManagedContextTransferPhase::Importing => {
                    RelayManagedContextTransferPhase::Importing
                }
                ManagedContextTransferPhase::Failed => {
                    return Err(managed_context_error(
                        "failed managed context transfer has no failure code",
                    ))
                }
                ManagedContextTransferPhase::Consumed => RelayManagedContextTransferPhase::Consumed,
            },
            accepted_bytes: status.accepted_bytes,
            archive_size_bytes: status.archive_size_bytes,
            expires_at_ms: status.expires_at_ms,
            receipt,
        },
    })
}

fn managed_context_failure_policy(error: &DaemonError) -> (&'static str, bool) {
    match error {
        DaemonError::ManagedContext {
            code, retryable, ..
        } => (code, *retryable),
        _ => ("managed_context_unavailable", true),
    }
}

async fn retire_terminal_import(
    store: ManagedContextTransferStore,
    transfer_id: String,
    original_error: DaemonError,
) -> DaemonError {
    let (failure_code, _) = managed_context_failure_policy(&original_error);
    match run_blocking(move || {
        store.retire_import(&transfer_id, failure_code, crate::session::unix_epoch_ms())
    })
    .await
    {
        Ok(()) => original_error,
        Err(error) => managed_context_unavailable(format!(
            "persist terminal managed context failure before replying: {error}"
        )),
    }
}

fn relay_receipt(
    receipt: ManagedContextPackageImportReceipt,
    receipt_sha256: &str,
) -> Result<RelayManagedContextImportReceipt, DaemonError> {
    let development = match receipt.development {
        crate::managed_context::package::ManagedContextImportedDevelopment::Empty => {
            RelayManagedDevelopmentContextImportReceipt::Empty
        }
        crate::managed_context::package::ManagedContextImportedDevelopment::FromSource {
            projects,
        } => RelayManagedDevelopmentContextImportReceipt::FromSource {
            projects: projects
                .into_iter()
                .map(|project| {
                    let receipt = project.receipt;
                    let destination_root = utf8_path(&receipt.destination_root)?;
                    let repositories = receipt
                        .repositories
                        .into_iter()
                        .map(|repository| {
                            Ok(RelayManagedContextImportedRepository {
                                workspace_kind: repository.workspace_kind,
                                repository_id: repository.repository_id,
                                role: repository.role,
                                target_directory: repository.target_directory,
                                destination_path: utf8_path(&repository.destination_path)?,
                                head_sha: repository.head_sha,
                            })
                        })
                        .collect::<Result<Vec<_>, DaemonError>>()?;
                    Ok(RelayManagedContextImportedProject {
                        project_id: project.project_id,
                        destination_root,
                        primary_repository_id: receipt.primary_repository_id,
                        repositories,
                    })
                })
                .collect::<Result<Vec<_>, DaemonError>>()?,
        },
    };
    Ok(RelayManagedContextImportReceipt {
        destination: receipt.destination.clone(),
        transfer_id: receipt.transfer_id,
        archive_sha256: receipt.package_sha256,
        plan_digest: receipt.plan_digest,
        development,
        kernel_context: match receipt.kernel_context {
            ManagedContextImportedKernelContext::Empty => {
                RelayManagedKernelContextImportReceipt::Empty
            }
            ManagedContextImportedKernelContext::FromKernel { receipt } => {
                RelayManagedKernelContextImportReceipt::FromKernel {
                    context_id: receipt.context_id,
                    source_kernel_id: receipt.source_kernel_id,
                    source_key_thumbprint: receipt.source_key_thumbprint,
                    snapshot_sha256: receipt.snapshot_sha256,
                    extension_count: receipt.extension_count,
                    dependency_count: receipt.dependency_count,
                }
            }
        },
        receipt_sha256: receipt_sha256.to_string(),
    })
}

fn utf8_path(path: &std::path::Path) -> Result<String, DaemonError> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| managed_context_error("managed context destination path is not UTF-8"))
}

async fn run_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| managed_context_error(format!("managed context task failed: {error}")))?
}

async fn run_import_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    run_import_blocking_with_spawner(operation, |task| {
        std::thread::Builder::new()
            .name("chariox-context-import".to_string())
            .stack_size(KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(task)
            .map(|_| ())
    })
    .await
}

type ImportThreadTask = Box<dyn FnOnce() + Send + 'static>;

async fn run_import_blocking_with_spawner<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
    spawn: impl FnOnce(ImportThreadTask) -> std::io::Result<()>,
) -> Result<T, DaemonError> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    spawn(Box::new(move || {
        let _ = sender.send(operation());
    }))
    .map_err(|error| {
        managed_context_unavailable(format!("start managed context import task: {error}"))
    })?;
    receiver.await.map_err(|_| {
        managed_context_unavailable("managed context import task exited without a result")
    })?
}

fn managed_context_error(message: impl Into<String>) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_import_failed",
        operation: "managed context relay import",
        message: message.into(),
        retryable: false,
    }
}

fn managed_context_unavailable(message: impl Into<String>) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_import_unavailable",
        operation: "managed context relay import",
        message: message.into(),
        retryable: true,
    }
}

fn managed_context_authorization_error(message: impl Into<String>) -> DaemonError {
    DaemonError::ManagedContext {
        code: "unauthorized",
        operation: "managed context relay import",
        message: message.into(),
        retryable: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn import_thread_creation_failure_is_retryable() {
        let error = run_import_blocking_with_spawner(
            || Ok::<_, DaemonError>(()),
            |_task| Err(std::io::Error::other("injected thread capacity failure")),
        )
        .await
        .expect_err("thread allocation failure must remain retryable");
        assert!(matches!(
            error,
            DaemonError::ManagedContext {
                code: "managed_context_import_unavailable",
                retryable: true,
                ..
            }
        ));
    }
}
