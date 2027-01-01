// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The active release of an installation, re-read from the release store and
//! re-verified against the owner's current publisher trust. A revoked
//! publisher or inactive installation yields nothing. No worker is needed.
use super::DurableKernelStateStore;
use chariox_app_package::{
    verify_app as verify, VerificationPolicy, VerifiedApp, VerifiedAppPackage,
};
use chariox_app_runtime::{
    app_catalog::AppCatalog,
    app_inbox::IncomingCatalog,
    app_outbox::EventCatalog,
    installation::{InstallationRegistry, StageTrustBinding},
    publisher_trust::{PublisherTrustRegistry, TrustedPublisherSnapshot},
    release_store::ReleaseStore,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const MAX_ACTIVE_RELEASE_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ActiveReleaseCacheKey {
    owner_id: String,
    installation_id: String,
    generation: u64,
    package_digest: String,
    trust_revision: u64,
}

struct CachedActiveReleaseMetadata {
    package_digest: String,
    capabilities: chariox_app_package::Capabilities,
    capabilities_json: Result<serde_json::Value, ActiveReleaseError>,
    event_catalog: Result<Arc<EventCatalog>, ActiveReleaseError>,
    incoming_catalog: Result<Arc<IncomingCatalog>, ActiveReleaseError>,
    outgoing_events:
        Result<Vec<(String, Vec<crate::local::NotificationSourceOption>)>, ActiveReleaseError>,
}

#[derive(Clone)]
enum CachedActiveReleaseEntry {
    Verified(Arc<CachedActiveReleaseMetadata>),
    Refused(ActiveReleaseError),
}

// The startup update scan and the first feed subscription can ask for the
// same archive concurrently. Only readers of that exact release should wait.
type ReleaseSlot = Arc<Mutex<Option<CachedActiveReleaseEntry>>>;

/// Bounded in-memory cache of verified active-release metadata and compiled
/// event catalogs keyed by `(owner_id, installation_id, generation,
/// package_digest, trust_revision)`.
///
/// Every lookup first checks the live SQLite trust binding so uninstalls,
/// generation upgrades, and publisher revocations never serve stale data while
/// eliminating repeated multi-megabyte `envelope.cxapp` reads, SHA-256 hashes,
/// and signature verifications on hot read paths like `ListAppInstallations`.
#[derive(Default)]
pub struct ActiveReleaseMetadataCache {
    entries: Mutex<HashMap<ActiveReleaseCacheKey, ReleaseSlot>>,
    #[cfg(any(test, feature = "test-support"))]
    verify_count: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for ActiveReleaseMetadataCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = self
            .entries
            .lock()
            .map(|guard| guard.len())
            .unwrap_or_default();
        f.debug_struct("ActiveReleaseMetadataCache")
            .field("entries", &len)
            .finish()
    }
}

impl ActiveReleaseMetadataCache {
    fn slot(&self, key: ActiveReleaseCacheKey) -> ReleaseSlot {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(slot) = entries.get(&key) {
            return Arc::clone(slot);
        }
        entries.retain(|existing, _| {
            existing.owner_id != key.owner_id || existing.installation_id != key.installation_id
        });
        if entries.len() >= MAX_ACTIVE_RELEASE_CACHE_ENTRIES {
            entries.clear();
        }
        Arc::clone(entries.entry(key).or_default())
    }

    fn evict_installation(&self, owner_id: &str, installation_id: &str) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|existing, _| {
                !(existing.owner_id == owner_id && existing.installation_id == installation_id)
            });
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn verify_count(&self) -> usize {
        self.verify_count.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cached_entry_count(&self) -> usize {
        self.entries
            .lock()
            .map(|guard| guard.len())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveReleaseError {
    NotActive,
    Untrusted,
    Unavailable,
    /// The App is older than this Chariox: the App needs an update.
    IncompatibleContract,
    /// The App is newer than this Chariox: Chariox on this machine needs an update.
    NeedsNewerChariox,
    Invalid,
    Storage,
}

impl ActiveReleaseError {
    /// The App and this Chariox do not fit together until one of them is updated.
    /// The answer stays the same for the life of this kernel and this release.
    fn is_version_refusal(self) -> bool {
        matches!(self, Self::IncompatibleContract | Self::NeedsNewerChariox)
    }
}

/// Tells an App that is too old from one that is too new; each needs the other side's update.
fn map_verify_error(bytes: &[u8], error: &chariox_app_package::PackageError) -> ActiveReleaseError {
    use chariox_app_package::ErrorCode;
    match error.code {
        ErrorCode::IncompatibleContract => {
            let order = chariox_app_package::inspect_manifest(
                bytes,
                &chariox_app_package::Limits::default(),
            )
            .map(|manifest| manifest.contract_order());
            match order {
                Ok(std::cmp::Ordering::Greater) => ActiveReleaseError::NeedsNewerChariox,
                _ => ActiveReleaseError::IncompatibleContract,
            }
        }
        // The package asks for a protocol or a feature this kernel does not have yet.
        ErrorCode::IncompatibleProtocol => ActiveReleaseError::NeedsNewerChariox,
        _ => ActiveReleaseError::Invalid,
    }
}

pub struct ActiveRelease {
    bytes: Vec<u8>,
    binding: StageTrustBinding,
    trust: TrustedPublisherSnapshot,
}

impl ActiveRelease {
    pub fn binding(&self) -> &StageTrustBinding {
        &self.binding
    }

    /// Reads the stored archive of an already-resolved binding. Worker start
    /// and worker-free reads share this and `verify`, so their policy matches.
    pub fn load(
        store_path: &std::path::Path,
        binding: StageTrustBinding,
        trust: TrustedPublisherSnapshot,
    ) -> Result<Self, ActiveReleaseError> {
        let bytes = ReleaseStore::open_or_create(store_path)
            .and_then(|store| store.open_stored_archive(binding.package_digest()))
            .and_then(|mut archive| archive.read_bytes())
            .map_err(|error| {
                crate::logging::warn_with_fields(
                    "app.release",
                    "App active release load refused",
                    serde_json::json!({
                        "installation_id": binding.token().installation_id,
                        "generation": binding.token().generation,
                        "publisher_id": trust.publisher().publisher_id,
                        "reason": format!("{error:?}"),
                    }),
                );
                ActiveReleaseError::Unavailable
            })?;
        Ok(Self {
            bytes,
            binding,
            trust,
        })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn generation(&self) -> u64 {
        self.binding.token().generation
    }
    pub fn publisher_id(&self) -> String {
        self.trust.publisher().publisher_id.clone()
    }
    pub fn event_catalog(
        &self,
        verified: &impl VerifiedApp,
    ) -> Result<Arc<EventCatalog>, ActiveReleaseError> {
        let catalog = AppCatalog::compile(verified, &self.binding, &self.trust)
            .map_err(|_| ActiveReleaseError::Untrusted)?;
        EventCatalog::compile(verified, Arc::new(catalog))
            .map(Arc::new)
            .map_err(|_| ActiveReleaseError::Invalid)
    }
    pub fn verify(&self) -> Result<VerifiedAppPackage<'_>, ActiveReleaseError> {
        let verified = verify(
            &self.bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![self.trust.publisher().clone()],
            ),
        )
        .map_err(|error| {
            crate::logging::warn_with_fields(
                "app.release",
                "App active release verification refused",
                serde_json::json!({
                    "installation_id": self.binding.token().installation_id,
                    "generation": self.binding.token().generation,
                    "publisher_id": self.trust.publisher().publisher_id,
                    "code": format!("{:?}", error.code),
                    "reason": error.message,
                }),
            );
            map_verify_error(&self.bytes, &error)
        })?;
        if verified.package_digest() != self.binding.package_digest() {
            crate::logging::warn_with_fields(
                "app.release",
                "App active release verification refused",
                serde_json::json!({
                    "installation_id": self.binding.token().installation_id,
                    "app_id": verified.manifest().app_id,
                    "version": verified.manifest().version,
                    "generation": self.binding.token().generation,
                    "reason": "package_digest_mismatch",
                }),
            );
            return Err(ActiveReleaseError::Invalid);
        }
        Ok(verified)
    }
}

/// The App error an owner sees when the active release cannot be read.
impl From<ActiveReleaseError> for crate::local::AppRequestErrorCode {
    fn from(error: ActiveReleaseError) -> Self {
        match error {
            ActiveReleaseError::NotActive => Self::NotFound,
            ActiveReleaseError::IncompatibleContract => Self::AppUpdateRequired,
            ActiveReleaseError::Untrusted
            | ActiveReleaseError::NeedsNewerChariox
            | ActiveReleaseError::Invalid => Self::Conflict,
            ActiveReleaseError::Unavailable | ActiveReleaseError::Storage => {
                Self::StorageUnavailable
            }
        }
    }
}

impl DurableKernelStateStore {
    /// Lightweight metadata lookup for the active release's `(binding, trust)` without
    /// reading or verifying the on-disk archive bytes. Distinguishes transient SQLite
    /// errors (`Storage`) from missing/untrusted bindings.
    pub fn active_app_release_trust_binding(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(StageTrustBinding, TrustedPublisherSnapshot), ActiveReleaseError> {
        let mut connection = self
            .lock_connection("durable_state.active_app_release")
            .map_err(|_| ActiveReleaseError::Storage)?;
        let binding = InstallationRegistry::new(&mut connection)
            .active_trust(owner, installation)
            .map_err(|err| match err {
                chariox_app_runtime::installation::VerifiedStageError::Installation(
                    chariox_app_runtime::installation::InstallationError::Database(_),
                ) => ActiveReleaseError::Storage,
                _ => ActiveReleaseError::NotActive,
            })?;
        let trust = PublisherTrustRegistry::new(&mut connection)
            .trusted_publisher(owner, binding.publisher_id(), binding.key_id())
            .map_err(|err| match err {
                chariox_app_runtime::publisher_trust::PublisherTrustError::Database(_) => {
                    ActiveReleaseError::Storage
                }
                _ => ActiveReleaseError::Untrusted,
            })?;
        Ok((binding, trust))
    }

    pub fn active_app_release(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<ActiveRelease, ActiveReleaseError> {
        let (binding, trust) = self.active_app_release_trust_binding(owner, installation)?;
        ActiveRelease::load(self.path(), binding, trust)
    }

    fn cached_active_app_metadata(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(u64, Arc<CachedActiveReleaseMetadata>), ActiveReleaseError> {
        let (binding, trust) = match self.active_app_release_trust_binding(owner, installation) {
            Ok(pair) => pair,
            Err(err @ (ActiveReleaseError::NotActive | ActiveReleaseError::Untrusted)) => {
                self.active_release_cache
                    .evict_installation(owner, installation);
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        let generation = binding.token().generation;
        let key = ActiveReleaseCacheKey {
            owner_id: owner.to_owned(),
            installation_id: installation.to_owned(),
            generation,
            package_digest: binding.package_digest().to_owned(),
            trust_revision: trust.revision(),
        };
        let slot = self.active_release_cache.slot(key);
        let mut entry = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = entry.clone() {
            return match cached {
                CachedActiveReleaseEntry::Verified(metadata) => Ok((generation, metadata)),
                CachedActiveReleaseEntry::Refused(error) => Err(error),
            };
        }
        let release = ActiveRelease::load(self.path(), binding, trust)?;
        #[cfg(any(test, feature = "test-support"))]
        self.active_release_cache
            .verify_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let verified = match release.verify() {
            Ok(verified) => verified,
            Err(err) => {
                if err.is_version_refusal() {
                    *entry = Some(CachedActiveReleaseEntry::Refused(err));
                }
                return Err(err);
            }
        };
        let capabilities = verified.manifest().capabilities.clone();
        let capabilities_json =
            serde_json::to_value(&capabilities).map_err(|_| ActiveReleaseError::Invalid);
        let event_catalog = release.event_catalog(&verified);
        let incoming_catalog = IncomingCatalog::compile(&verified)
            .map(Arc::new)
            .map_err(|_| ActiveReleaseError::Invalid);
        let outgoing_events = verified
            .declarations()
            .events
            .iter()
            .filter(|decl| {
                matches!(
                    decl.direction,
                    chariox_app_package::EventDirection::Outgoing
                        | chariox_app_package::EventDirection::Both
                )
            })
            .map(|decl| {
                let options = chariox_app_package::event_options(&decl.payload_schema)
                    .map_err(|_| ActiveReleaseError::Invalid)?;
                Ok((decl.name.clone(), options))
            })
            .collect::<Result<Vec<_>, ActiveReleaseError>>();
        let metadata = Arc::new(CachedActiveReleaseMetadata {
            package_digest: verified.package_digest().to_owned(),
            capabilities,
            capabilities_json,
            event_catalog,
            incoming_catalog,
            outgoing_events,
        });
        *entry = Some(CachedActiveReleaseEntry::Verified(Arc::clone(&metadata)));
        Ok((generation, metadata))
    }

    /// True when the installation's active release uses an older App contract
    /// than this kernel runs and needs an update before it can start.
    pub fn active_app_needs_update(&self, owner: &str, installation: &str) -> bool {
        self.active_app_version_refusal(owner, installation)
            == Some(ActiveReleaseError::IncompatibleContract)
    }

    /// Why this Chariox and the installation's active release do not fit together, or
    /// `None`: `IncompatibleContract` waits for the App, `NeedsNewerChariox` for Chariox.
    pub fn active_app_version_refusal(
        &self,
        owner: &str,
        installation: &str,
    ) -> Option<ActiveReleaseError> {
        self.cached_active_app_metadata(owner, installation)
            .err()
            .filter(|error| error.is_version_refusal())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn active_release_verify_count(&self) -> usize {
        self.active_release_cache.verify_count()
    }

    /// The installation's verified event catalog, whether or not it runs.
    pub fn active_app_event_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Arc<EventCatalog>, ActiveReleaseError> {
        let (_, metadata) = self.cached_active_app_metadata(owner, installation)?;
        metadata.event_catalog.clone()
    }

    /// The active generation and its signed incoming event schemas.
    pub fn active_app_incoming_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(u64, Arc<IncomingCatalog>), ActiveReleaseError> {
        let (generation, metadata) = self.cached_active_app_metadata(owner, installation)?;
        Ok((generation, metadata.incoming_catalog.clone()?))
    }

    /// Declared outgoing events and their `x-chariox-options` for an active
    /// installation, used to expose outgoing App events to Notification Center.
    pub fn active_app_outgoing_events(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Vec<(String, Vec<crate::local::NotificationSourceOption>)>, ActiveReleaseError>
    {
        let (_, metadata) = self.cached_active_app_metadata(owner, installation)?;
        metadata.outgoing_events.clone()
    }

    /// The active release's package digest and signed capabilities (protocol
    /// 361 App sets).
    pub fn active_app_capabilities(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(String, serde_json::Value), ActiveReleaseError> {
        let (_, metadata) = self.cached_active_app_metadata(owner, installation)?;
        Ok((
            metadata.package_digest.clone(),
            metadata.capabilities_json.clone()?,
        ))
    }

    /// The signer and approved capabilities digest of the active release
    /// (protocol 366 App plans), with its package digest.
    pub fn active_app_release_identity(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(String, crate::workflow_publication_apps::ReleaseIdentity), ActiveReleaseError>
    {
        let mut connection = self
            .lock_connection("durable_state.active_app_release_identity")
            .map_err(|_| ActiveReleaseError::Storage)?;
        let registry = InstallationRegistry::new(&mut connection);
        let binding = registry
            .active_trust(owner, installation)
            .map_err(|_| ActiveReleaseError::NotActive)?;
        let active = registry
            .get(installation)
            .ok()
            .and_then(|installation| installation.active)
            .ok_or(ActiveReleaseError::NotActive)?;
        if active.release.package_digest != binding.package_digest() {
            return Err(ActiveReleaseError::Invalid);
        }
        Ok((
            active.release.package_digest,
            crate::workflow_publication_apps::ReleaseIdentity {
                capabilities_digest: active.release.capabilities_digest,
                publisher_key_id: binding.key_id().to_owned(),
                publisher_key_fingerprint: binding.public_key_fingerprint().to_owned(),
            },
        ))
    }

    /// Protocol 367: the signed capabilities of a release in the local release
    /// store, re-verified against the owner's current trust in its signer.
    pub fn stored_app_release_capabilities(
        &self,
        owner: &str,
        publisher_id: &str,
        key_id: &str,
        package_digest: &str,
    ) -> Result<serde_json::Value, ActiveReleaseError> {
        let trust = {
            let mut connection = self
                .lock_connection("durable_state.stored_app_release")
                .map_err(|_| ActiveReleaseError::Storage)?;
            PublisherTrustRegistry::new(&mut connection)
                .trusted_publisher(owner, publisher_id, key_id)
                .map_err(|_| ActiveReleaseError::Untrusted)?
        };
        let bytes = ReleaseStore::open_or_create(self.path())
            .and_then(|store| store.open_stored_archive(package_digest))
            .and_then(|mut archive| archive.read_bytes())
            .map_err(|_| ActiveReleaseError::Unavailable)?;
        let verified = verify(
            &bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![trust.publisher().clone()],
            ),
        )
        .map_err(|error| map_verify_error(&bytes, &error))?;
        if verified.package_digest() != package_digest {
            return Err(ActiveReleaseError::Invalid);
        }
        serde_json::to_value(verified.manifest().capabilities)
            .map_err(|_| ActiveReleaseError::Invalid)
    }

    /// The active release's signed `capabilities.connections` (protocol 359)
    /// and `capabilities.eventRouting` (protocol 1011): what an owner's
    /// connection grant lets the App do.
    pub fn active_app_connection_capabilities(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<chariox_app_package::Capabilities, ActiveReleaseError> {
        let (_, metadata) = self.cached_active_app_metadata(owner, installation)?;
        Ok(metadata.capabilities.clone())
    }
}
