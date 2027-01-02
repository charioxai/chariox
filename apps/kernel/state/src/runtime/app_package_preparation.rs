// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Verified upload-to-release preparation, below terminal adapters. This owns no
//! second database, never grants capabilities, and never starts an App worker.

#[cfg(any(test, feature = "test-support"))]
use std::fs::File;
use std::io::Read;
use std::sync::Arc;

use chariox_app_package::{
    inspect_manifest, inspect_publisher, verify_app as verify, ErrorCode, Limits, ReleaseManifest,
    VerificationPolicy, VerifiedApp,
};
use chariox_app_runtime::{
    installation::{VerifiedInstallCandidate, VerifiedStageError},
    package_upload::{UploadError, MAX_UPLOAD_ARCHIVE_BYTES},
    publisher_trust::PublisherTrustError,
    release_store::{ReleaseStore, ReleaseStoreError, StageBudget, StagedRelease},
    worker_process::node::{NodeRuntime, NodeUnavailable},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::app_package_upload_control::AppPackageUploadControl;
use crate::durable_state::{app_publishers::AppPublisherError, DurableKernelStateStore};

const MAX_STAGE_BYTES: u64 = 512 * 1024 * 1024;
const HOST_RESERVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub enum PreparationSource {
    Publisher,
    Personal,
    Dev { expected_upload_digest: String },
}

/// Safe classifications, not raw I/O messages or paths. PublicationInterrupted
/// means retrying the same upload is safe: publication may already be visible,
/// and ReleaseStore revalidates/seals/syncs it before acknowledging reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationError {
    InvalidRequest,
    UploadNotFound,
    UploadIncomplete,
    UploadConflict,
    UploadDigestMismatch,
    Busy,
    LimitExceeded,
    PublisherNotEnrolled,
    DevVaultUnavailable,
    /// The Vault holds another dev key than the one this kernel bound.
    DevIdentityChanged,
    PublisherRevoked,
    PackageRejected(ErrorCode),
    AppContractOlder,
    AppContractNewer,
    LegacyNodePackage,
    NodeRuntimeUnavailable(NodeUnavailable),
    /// Only Apps Chariox distributes may declare `capabilities.agents`.
    AgentsRightReserved,
    /// The package names Chariox as its publisher, but none of this release's Chariox keys
    /// signed it: an old copy, a release older than the key, or somebody else's App.
    CharioxKeyUnknown,
    InsufficientStorage,
    UnsafeRelease,
    ArchiveMismatch,
    PublicationInterrupted,
    StorageUnavailable,
}

type Result<T> = std::result::Result<T, PreparationError>;

/// Created only after enrolled-key verification and durable publication. Keep
/// this owner, immutable candidate and anchored directory together through the
/// next installer step. It is neither current authorization nor runtime health:
/// the candidate's enrollment revision is rechecked by the durable writer.
/// No display path or caller-supplied verification flag is exposed.
pub struct PreparedAppPackage {
    owner: String,
    candidate: VerifiedInstallCandidate,
    // Keep the owned release directory pinned with its verified candidate until installation.
    _release: StagedRelease,
}

impl PreparedAppPackage {
    pub fn candidate(&self, trusted_owner: &str) -> Result<&VerifiedInstallCandidate> {
        self.require_owner(trusted_owner)?;
        Ok(&self.candidate)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn directory(&self, trusted_owner: &str) -> Result<&File> {
        self.require_owner(trusted_owner)?;
        Ok(&self._release.directory)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reused(&self) -> bool {
        self._release.reused
    }

    fn require_owner(&self, owner: &str) -> Result<()> {
        if owner != self.owner {
            return Err(PreparationError::UploadNotFound);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct AppPackagePreparation {
    store: DurableKernelStateStore,
    uploads: AppPackageUploadControl,
    // Created once by the kernel service, shared by every service clone. A
    // single verification/publication bounds archive allocations and prevents
    // this service's own concurrent staging from overspending its reservation.
    preparation: Arc<Semaphore>,
    vault_config: crate::config::UserCredentialVaultConfig,
    kernel_id: String,
    #[cfg(any(test, feature = "test-support"))]
    node_runtime: Arc<std::sync::Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>>,
}

impl AppPackagePreparation {
    fn personal_scope(&self, owner: &str) -> String {
        use sha2::Digest as _;
        let mut hash = sha2::Sha256::new();
        hash.update((self.kernel_id.len() as u64).to_be_bytes());
        hash.update(self.kernel_id.as_bytes());
        hash.update(owner.as_bytes());
        format!("{:x}", hash.finalize())
    }

    pub(super) fn sign_personal_release(
        &self,
        owner: &str,
        bytes: &[u8],
        generation: u64,
        owner_turn_active: &dyn Fn() -> bool,
    ) -> std::result::Result<Vec<u8>, &'static str> {
        use crate::durable_state::app_publishers::AppPublisherMutation;
        let scope = self.personal_scope(owner);
        let key =
            crate::secret::RuntimeSecretService::with_vault_config(Vec::new(), &self.vault_config)
                .and_then(|vault| vault.personal_app_signing_key(&scope))
                .map_err(|_| "Open the Vault and release the App again.")?;
        let receipt = self
            .store
            .mutate_app_publisher_with_budget(
                owner,
                AppPublisherMutation::BindPersonalIdentity {
                    scope,
                    public_key: key.verifying_key().to_bytes(),
                    owner_requested_recovery: owner_turn_active(),
                },
                super::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
            )
            .map_err(|_| "Ask to update this App again on the computer where you made it.")?;
        chariox_app_package::dev_bundle::sign_personal_bundle(
            bytes,
            &key,
            &Limits::default(),
            &receipt.key_id,
            generation,
        )
        .map_err(|_| "Check the App files and release again.")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_node_runtime(&self, worker: std::path::PathBuf, node: std::path::PathBuf) {
        *self
            .node_runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((worker, node));
    }

    fn node_runtime_unavailable(&self) -> Option<NodeUnavailable> {
        #[cfg(any(test, feature = "test-support"))]
        {
            if let Some((worker, node)) = self
                .node_runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            {
                return NodeRuntime::open(&worker, &node)
                    .err()
                    .map(|_| NodeRuntime::unavailable(&worker, true));
            }
        }
        NodeRuntime::unavailable_beside_kernel()
    }
    /// Frees the upload a durably staged operation came from. Best effort:
    /// expiry removes an upload this misses.
    pub fn release_upload(&self, owner: &str, handle: &str) {
        self.uploads
            .release_staged(owner, handle, crate::session::unix_epoch_ms());
    }

    /// Reuse the AppControl upload service, not a second open of its live store.
    /// Construct once per kernel and clone. Constructor performs no I/O.
    pub fn new(
        store: DurableKernelStateStore,
        uploads: AppPackageUploadControl,
        vault_config: crate::config::UserCredentialVaultConfig,
        kernel_id: String,
    ) -> Self {
        Self {
            store,
            uploads,
            preparation: Arc::new(Semaphore::new(1)),
            vault_config,
            kernel_id,
            #[cfg(any(test, feature = "test-support"))]
            node_runtime: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Both admission permits are retained in the blocking task until all file
    /// and verification work finishes, even if its awaiting client disconnects.
    pub async fn prepare_portable(
        &self,
        trusted_owner: String,
        upload_handle: String,
        admission: OwnedSemaphorePermit,
        source: PreparationSource,
    ) -> Result<PreparedAppPackage> {
        let service = self.clone();
        admitted_blocking(Arc::clone(&self.preparation), admission, move || {
            // With a native v2 runtime installed, accept portable packages
            // only; without one the enrolled legacy path stays usable.
            let portable_only =
                chariox_app_runtime::worker_process::wasm::WasmRuntime::beside_kernel().is_ok()
                    || service.node_runtime_unavailable().is_none();
            service.prepare_at(
                &trusted_owner,
                &upload_handle,
                crate::session::unix_epoch_ms(),
                portable_only,
                |_| Ok(()),
                source,
            )
        })
        .await
    }

    // Retained Node installations, built-in Node Apps, and their lifecycle
    // fixtures use the existing verifier/store. User installation requests use prepare_portable.
    pub async fn prepare(
        &self,
        trusted_owner: String,
        upload_handle: String,
        admission: OwnedSemaphorePermit,
        source: PreparationSource,
    ) -> Result<PreparedAppPackage> {
        let service = self.clone();
        admitted_blocking(Arc::clone(&self.preparation), admission, move || {
            service.prepare_at(
                &trusted_owner,
                &upload_handle,
                crate::session::unix_epoch_ms(),
                false,
                |_| Ok(()),
                source,
            )
        })
        .await
    }

    fn prepare_at(
        &self,
        owner: &str,
        handle: &str,
        now_ms: u64,
        portable_only: bool,
        checkpoint: impl FnMut(PreparationCheckpoint) -> Result<()>,
        source: PreparationSource,
    ) -> Result<PreparedAppPackage> {
        // Finalize authenticates the owner/handle, rejects partial or expired
        // uploads, rehashes the exact file and retains its existing upload lease.
        let upload = self
            .uploads
            .finalize_for_preparation(owner, handle, now_ms)
            .map_err(upload_error)?;
        let expected = upload.status().expected_size;
        if expected == 0 || expected > MAX_UPLOAD_ARCHIVE_BYTES {
            return Err(PreparationError::LimitExceeded);
        }
        let capacity = usize::try_from(expected).map_err(|_| PreparationError::LimitExceeded)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(capacity)
            .map_err(|_| PreparationError::LimitExceeded)?;
        // Keep the anchored lease alive through verification and publication.
        // The extra byte detects inconsistent size without unbounded reading.
        upload
            .file()
            .take(expected + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| PreparationError::StorageUnavailable)?;
        if bytes.len() != capacity {
            return Err(PreparationError::UploadDigestMismatch);
        }
        if let PreparationSource::Dev {
            expected_upload_digest,
        } = &source
        {
            if &upload.status().sha256 != expected_upload_digest {
                return Err(PreparationError::UploadDigestMismatch);
            }
            let secrets = crate::secret::RuntimeSecretService::with_vault_config(
                Vec::new(),
                &self.vault_config,
            )
            .map_err(|_| PreparationError::DevVaultUnavailable)?;
            let key = secrets
                .app_dev_signing_key(&self.kernel_id)
                .map_err(|_| PreparationError::DevVaultUnavailable)?;
            self.store
                .mutate_app_publisher_with_budget(
                    owner,
                    crate::durable_state::app_publishers::AppPublisherMutation::BindDevIdentity {
                        public_key: key.verifying_key().to_bytes(),
                    },
                    super::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
                )
                .map_err(publisher_error)?;
            let bytes =
                chariox_app_package::dev_bundle::sign_dev_bundle(&bytes, &key, &Limits::default())
                    .map_err(|e| PreparationError::PackageRejected(e.code))?;
            use sha2::Digest as _;
            let digest = format!("sha256:{:x}", sha2::Sha256::digest(&bytes));
            self.verify_and_stage(owner, &bytes, &digest, portable_only, &source, checkpoint)
        } else {
            let claimed = inspect_publisher(&bytes, &Limits::default())
                .map_err(|e| PreparationError::PackageRejected(e.code))?;
            if claimed.id == chariox_app_package::v2::DEV_PUBLISHER_ID {
                return Err(PreparationError::PackageRejected(
                    ErrorCode::UntrustedPublisher,
                ));
            }
            self.verify_and_stage(
                owner,
                &bytes,
                &upload.status().sha256,
                portable_only,
                &source,
                checkpoint,
            )
        }
    }

    /// Protocol 367: a release already in the local release store (a
    /// deployment copy's install), re-verified against the owner's current
    /// enrolled publisher trust. Retained Node releases keep this existing
    /// deployment path until P1; uploaded packages use the portable-only gate.
    pub async fn prepare_release(
        &self,
        trusted_owner: String,
        package_digest: String,
        admission: OwnedSemaphorePermit,
    ) -> Result<PreparedAppPackage> {
        let service = self.clone();
        admitted_blocking(Arc::clone(&self.preparation), admission, move || {
            let bytes = ReleaseStore::open_or_create(service.store.path())
                .and_then(|store| store.open_stored_archive(&package_digest))
                .and_then(|mut archive| archive.read_bytes())
                .map_err(|_| PreparationError::UploadNotFound)?;
            service.verify_and_stage(
                &trusted_owner,
                &bytes,
                &package_digest,
                false,
                &PreparationSource::Publisher,
                |_| Ok(()),
            )
        })
        .await
    }

    fn verify_and_stage(
        &self,
        owner: &str,
        bytes: &[u8],
        expected_digest: &str,
        portable_only: bool,
        source: &PreparationSource,
        checkpoint: impl FnMut(PreparationCheckpoint) -> Result<()>,
    ) -> Result<PreparedAppPackage> {
        let result = self.verify_and_stage_inner(
            owner,
            bytes,
            expected_digest,
            portable_only,
            source,
            checkpoint,
        );
        if let Err(error) = &result {
            let claimed = inspect_publisher(bytes, &Limits::default()).ok();
            crate::logging::warn_with_fields(
                "app.install",
                "App package preparation refused",
                serde_json::json!({
                    "publisher_id": claimed.as_ref().map(|p| p.id.as_str()),
                    "key_id": claimed.as_ref().map(|p| p.key_id.as_str()),
                    "reason": format!("{error:?}"),
                }),
            );
        }
        result
    }

    fn verify_and_stage_inner(
        &self,
        owner: &str,
        bytes: &[u8],
        expected_digest: &str,
        portable_only: bool,
        source: &PreparationSource,
        mut checkpoint: impl FnMut(PreparationCheckpoint) -> Result<()>,
    ) -> Result<PreparedAppPackage> {
        let (claimed, contract) = match inspect_manifest(bytes, &Limits::default())
            .map_err(|e| PreparationError::PackageRejected(e.code))?
        {
            ReleaseManifest::Node(m) => (
                m.publisher,
                m.app_contract_version
                    .cmp(&chariox_app_package::APP_CONTRACT_VERSION),
            ),
            ReleaseManifest::Wasm(m) => (
                m.publisher,
                m.app_contract_version
                    .cmp(&chariox_app_package::v2::APP_CONTRACT_VERSION_V2),
            ),
        };
        let personal = claimed.id == chariox_app_package::v2::PERSONAL_PUBLISHER_ID;
        if personal != matches!(source, PreparationSource::Personal)
            || (personal
                && claimed.key_id.split('.').next() != Some(self.personal_scope(owner).as_str()))
        {
            return Err(PreparationError::PublisherNotEnrolled);
        }
        let trust = match self
            .store
            .trusted_app_publisher(owner, &claimed.id, &claimed.key_id)
        {
            Ok(trust) => trust,
            Err(AppPublisherError::Trust(PublisherTrustError::NotFound)) => {
                if let Some(pin) = crate::runtime::builtin_apps::chariox_publisher_keys()
                    .into_iter()
                    .find(|key| key.publisher_id == claimed.id && key.key_id == claimed.key_id)
                {
                    crate::runtime::store::ensure_trusted_publisher_enrolled(
                        &self.store,
                        owner,
                        &pin,
                    )
                    .map_err(publisher_error)?;
                    self.store
                        .trusted_app_publisher(owner, &claimed.id, &claimed.key_id)
                        .map_err(publisher_error)?
                } else {
                    return Err(
                        if crate::runtime::builtin_apps::names_chariox(&claimed.id) {
                            PreparationError::CharioxKeyUnknown
                        } else {
                            PreparationError::PublisherNotEnrolled
                        },
                    );
                }
            }
            Err(other) => return Err(publisher_error(other)),
        };
        let policy = VerificationPolicy::new(
            crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
            vec![trust.publisher().clone()],
        );
        // Only refine the verifier's contract refusal. A matching version can
        // still fail for other reasons, such as an unsupported broker contract.
        let verified = verify(bytes, &policy).map_err(|e| match (e.code, contract) {
            (ErrorCode::IncompatibleContract, std::cmp::Ordering::Less) => {
                PreparationError::AppContractOlder
            }
            (ErrorCode::IncompatibleContract, std::cmp::Ordering::Greater) => {
                PreparationError::AppContractNewer
            }
            _ => PreparationError::PackageRejected(e.code),
        })?;
        if verified.package_digest() != expected_digest {
            return Err(PreparationError::UploadDigestMismatch);
        }
        if !verified.manifest().capabilities.agents.is_empty()
            && crate::runtime::builtin_apps::agent_rights(&verified).is_empty()
        {
            return Err(
                if crate::runtime::builtin_apps::names_chariox(&claimed.id) {
                    PreparationError::CharioxKeyUnknown
                } else {
                    PreparationError::AgentsRightReserved
                },
            );
        }
        if portable_only && matches!(verified, chariox_app_package::VerifiedAppPackage::Node(_)) {
            return Err(PreparationError::LegacyNodePackage);
        }
        if matches!(
            &verified,
            chariox_app_package::VerifiedAppPackage::Wasm(package)
                if package.manifest().runtime.node_entry().is_some()
        ) {
            if let Some(reason) = self.node_runtime_unavailable() {
                return Err(PreparationError::NodeRuntimeUnavailable(reason));
            }
        }
        let candidate = VerifiedInstallCandidate::from_verified(&verified, &trust).map_err(
            |error| match error {
                VerifiedStageError::SignerMismatch => {
                    PreparationError::PackageRejected(ErrorCode::InvalidSignature)
                }
                _ => PreparationError::StorageUnavailable,
            },
        )?;
        checkpoint(PreparationCheckpoint::Verified)?;
        let releases = ReleaseStore::open_or_create(self.store.path())
            .map_err(|_| PreparationError::StorageUnavailable)?;
        releases.collect_abandoned().map_err(release_error)?;
        let reservation = releases
            .required_reservation(&verified, bytes)
            .map_err(release_error)?;
        if reservation > MAX_STAGE_BYTES {
            return Err(PreparationError::LimitExceeded);
        }
        let release = releases
            .stage(
                &verified,
                bytes,
                StageBudget {
                    max_stage_bytes: MAX_STAGE_BYTES,
                    reserved_bytes: reservation,
                    host_reserve_bytes: HOST_RESERVE_BYTES,
                },
            )
            .map_err(release_error)?;
        checkpoint(PreparationCheckpoint::Published)?;
        Ok(PreparedAppPackage {
            owner: owner.into(),
            candidate,
            _release: release,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreparationCheckpoint {
    Verified,
    Published,
}

async fn admitted_blocking<T: Send + 'static>(
    preparation: Arc<Semaphore>,
    admission: OwnedSemaphorePermit,
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let reservation = preparation
        .try_acquire_owned()
        .map_err(|_| PreparationError::Busy)?;
    tokio::task::spawn_blocking(move || {
        let _admission = admission;
        let _reservation = reservation;
        operation()
    })
    .await
    .map_err(|_| PreparationError::StorageUnavailable)?
}

fn upload_error(error: UploadError) -> PreparationError {
    match error {
        UploadError::Invalid(_) => PreparationError::InvalidRequest,
        UploadError::NotFound => PreparationError::UploadNotFound,
        UploadError::Incomplete => PreparationError::UploadIncomplete,
        UploadError::Conflict => PreparationError::UploadConflict,
        UploadError::DigestMismatch => PreparationError::UploadDigestMismatch,
        UploadError::Busy => PreparationError::Busy,
        UploadError::Limit => PreparationError::LimitExceeded,
        _ => PreparationError::StorageUnavailable,
    }
}

fn publisher_error(error: AppPublisherError) -> PreparationError {
    match error {
        AppPublisherError::Trust(PublisherTrustError::NotFound) => {
            PreparationError::PublisherNotEnrolled
        }
        AppPublisherError::Trust(PublisherTrustError::Revoked) => {
            PreparationError::PublisherRevoked
        }
        AppPublisherError::Trust(PublisherTrustError::Conflict) => {
            PreparationError::DevIdentityChanged
        }
        _ => PreparationError::StorageUnavailable,
    }
}

fn release_error(error: ReleaseStoreError) -> PreparationError {
    match error {
        ReleaseStoreError::Busy => PreparationError::Busy,
        ReleaseStoreError::ReservationExceeded | ReleaseStoreError::EntryLimit => {
            PreparationError::LimitExceeded
        }
        ReleaseStoreError::HostReserve => PreparationError::InsufficientStorage,
        ReleaseStoreError::UnsafeEntry | ReleaseStoreError::InvalidExisting => {
            PreparationError::UnsafeRelease
        }
        ReleaseStoreError::ArchiveMismatch => PreparationError::ArchiveMismatch,
        ReleaseStoreError::InvalidRoot => PreparationError::StorageUnavailable,
        ReleaseStoreError::Io(_) => PreparationError::PublicationInterrupted,
    }
}

#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-support"))]
pub mod test_package;
