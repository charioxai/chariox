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

/// Bounded in-memory cache of verified active-release metadata and compiled
/// event catalogs keyed by `(owner_id, installation_id, generation,
/// package_digest, trust_revision)`.
///
/// Every lookup first checks the live SQLite trust binding so uninstalls,
/// generation upgrades, and publisher revocations never serve stale data while
/// eliminating repeated multi-megabyte `envelope.cxapp` reads, SHA-256 hashes,
/// and signature verifications on hot read paths like `ListAppInstallations`.
#[derive(Default)]
pub(crate) struct ActiveReleaseMetadataCache {
    entries: Mutex<HashMap<ActiveReleaseCacheKey, Arc<CachedActiveReleaseMetadata>>>,
    #[cfg(test)]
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
    fn get(&self, key: &ActiveReleaseCacheKey) -> Option<Arc<CachedActiveReleaseMetadata>> {
        let guard = self.entries.lock().ok()?;
        guard.get(key).cloned()
    }

    fn insert(&self, key: ActiveReleaseCacheKey, value: Arc<CachedActiveReleaseMetadata>) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|existing, _| {
                !(existing.owner_id == key.owner_id
                    && existing.installation_id == key.installation_id)
            });
            if guard.len() >= MAX_ACTIVE_RELEASE_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, value);
        }
    }

    fn evict_installation(&self, owner_id: &str, installation_id: &str) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|existing, _| {
                !(existing.owner_id == owner_id && existing.installation_id == installation_id)
            });
        }
    }

    #[cfg(test)]
    fn verify_count(&self) -> usize {
        self.verify_count.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    fn cached_entry_count(&self) -> usize {
        self.entries
            .lock()
            .map(|guard| guard.len())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveReleaseError {
    NotActive,
    Untrusted,
    Unavailable,
    Invalid,
    Storage,
}

pub(crate) struct ActiveRelease {
    bytes: Vec<u8>,
    binding: StageTrustBinding,
    trust: TrustedPublisherSnapshot,
}

impl ActiveRelease {
    pub(crate) fn binding(&self) -> &StageTrustBinding {
        &self.binding
    }

    /// Reads the stored archive of an already-resolved binding. Worker start
    /// and worker-free reads share this and `verify`, so their policy matches.
    pub(crate) fn load(
        store_path: &std::path::Path,
        binding: StageTrustBinding,
        trust: TrustedPublisherSnapshot,
    ) -> Result<Self, ActiveReleaseError> {
        let bytes = ReleaseStore::open_or_create(store_path)
            .and_then(|store| store.open_stored_archive(binding.package_digest()))
            .and_then(|mut archive| archive.read_bytes())
            .map_err(|_| ActiveReleaseError::Unavailable)?;
        Ok(Self {
            bytes,
            binding,
            trust,
        })
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub(crate) fn generation(&self) -> u64 {
        self.binding.token().generation
    }
    pub(crate) fn publisher_id(&self) -> String {
        self.trust.publisher().publisher_id.clone()
    }
    pub(crate) fn event_catalog(
        &self,
        verified: &impl VerifiedApp,
    ) -> Result<Arc<EventCatalog>, ActiveReleaseError> {
        let catalog = AppCatalog::compile(verified, &self.binding, &self.trust)
            .map_err(|_| ActiveReleaseError::Untrusted)?;
        EventCatalog::compile(verified, Arc::new(catalog))
            .map(Arc::new)
            .map_err(|_| ActiveReleaseError::Invalid)
    }
    pub(crate) fn verify(&self) -> Result<VerifiedAppPackage<'_>, ActiveReleaseError> {
        let verified = verify(
            &self.bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![self.trust.publisher().clone()],
            ),
        )
        .map_err(|_| ActiveReleaseError::Invalid)?;
        if verified.package_digest() != self.binding.package_digest() {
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
            ActiveReleaseError::Untrusted | ActiveReleaseError::Invalid => Self::Conflict,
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
    pub(crate) fn active_app_release_trust_binding(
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

    pub(crate) fn active_app_release(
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
        if let Some(cached) = self.active_release_cache.get(&key) {
            return Ok((generation, cached));
        }
        let release = ActiveRelease::load(self.path(), binding, trust)?;
        let verified = release.verify()?;
        #[cfg(test)]
        self.active_release_cache
            .verify_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        self.active_release_cache.insert(key, Arc::clone(&metadata));
        Ok((generation, metadata))
    }

    #[cfg(test)]
    pub(crate) fn active_release_verify_count(&self) -> usize {
        self.active_release_cache.verify_count()
    }

    /// The installation's verified event catalog, whether or not it runs.
    pub(crate) fn active_app_event_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<Arc<EventCatalog>, ActiveReleaseError> {
        let (_, metadata) = self.cached_active_app_metadata(owner, installation)?;
        metadata.event_catalog.clone()
    }

    /// The active generation and its signed incoming event schemas.
    pub(crate) fn active_app_incoming_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(u64, Arc<IncomingCatalog>), ActiveReleaseError> {
        let (generation, metadata) = self.cached_active_app_metadata(owner, installation)?;
        Ok((generation, metadata.incoming_catalog.clone()?))
    }

    /// Declared outgoing events and their `x-chariox-options` for an active
    /// installation, used to expose outgoing App events to Notification Center.
    pub(crate) fn active_app_outgoing_events(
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
    pub(crate) fn active_app_capabilities(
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
    pub(crate) fn active_app_release_identity(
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
    pub(crate) fn stored_app_release_capabilities(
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
        .map_err(|_| ActiveReleaseError::Invalid)?;
        if verified.package_digest() != package_digest {
            return Err(ActiveReleaseError::Invalid);
        }
        serde_json::to_value(verified.manifest().capabilities)
            .map_err(|_| ActiveReleaseError::Invalid)
    }

    /// The active release's signed `capabilities.connections` (protocol 359)
    /// and `capabilities.eventRouting` (protocol 1011): what an owner's
    /// connection grant lets the App do.
    pub(crate) fn active_app_connection_capabilities(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<chariox_app_package::Capabilities, ActiveReleaseError> {
        let (_, metadata) = self.cached_active_app_metadata(owner, installation)?;
        Ok(metadata.capabilities.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
    use crate::durable_state::app_publishers::AppPublisherMutation;
    use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
    use chariox_app_runtime::installation::{
        CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate,
    };
    use chariox_app_runtime::publisher_trust::TrustDecision;
    use chariox_app_runtime::release_store::StageBudget;

    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "chariox-active-release-cache-{}-{:016x}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir(&root).unwrap();
            Self(std::fs::canonicalize(root).unwrap())
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn active_release_metadata_cache_verifies_once_and_invalidates_on_upgrade_trust_and_uninstall()
    {
        let scratch = ScratchDir::new();
        let store = DurableKernelStateStore::open_owned(scratch.0.join("kernel.sqlite")).unwrap();
        crate::durable_state::app_state::fixture_staged_inbox_installation(&store, "alice");

        assert_eq!(store.active_release_verify_count(), 0);
        for _ in 0..5 {
            let event_catalog = store
                .active_app_event_catalog("alice", "installed")
                .unwrap();
            assert!(event_catalog.outgoing_events().next().is_some());
            let (generation, incoming) = store
                .active_app_incoming_catalog("alice", "installed")
                .unwrap();
            assert_eq!(generation, 1);
            assert!(incoming.version("received").is_some());
            let outgoing = store
                .active_app_outgoing_events("alice", "installed")
                .unwrap();
            assert!(!outgoing.is_empty());
            let (digest, caps_json) = store.active_app_capabilities("alice", "installed").unwrap();
            assert!(digest.starts_with("sha256:"));
            assert!(caps_json.is_object());
            let _ = store
                .active_app_connection_capabilities("alice", "installed")
                .unwrap();
            let installation = store.get_app_installation("alice", "installed").unwrap();
            let projected = crate::runtime::app_control::projection::installation_with_events(
                &store,
                "alice",
                installation,
            );
            assert!(!projected.events.is_empty());
        }
        assert_eq!(
            store.active_release_verify_count(),
            1,
            "repeated active-release metadata reads must verify the .cxapp archive only once"
        );
        assert_eq!(store.active_release_cache.cached_entry_count(), 1);

        // Upgrade installation to generation 2 with a distinct package digest:
        // cache must evict the old generation and verify the new release once.
        let (v2_bytes, publisher) =
            crate::durable_state::app_state::fixture_release_package("2.0.0", 2, true);
        let verified_v2 = verify(
            &v2_bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_v2,
                &v2_bytes,
                StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();
        let trust = store
            .trusted_app_publisher("alice", &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = VerifiedInstallCandidate::from_verified(&verified_v2, &trust).unwrap();
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::Stage {
                    installation_id: "installed".into(),
                    expected_generation: 1,
                    candidate,
                    now_ms: 10,
                },
            )
            .unwrap()
        else {
            panic!("expected staged update");
        };
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: CapabilityDecision::Approved {
                        approval: CapabilityApproval {
                            decision_id: "approve-v2".into(),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 11,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 12,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 13,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 14,
                },
            )
            .unwrap();

        let (v2_digest, _) = store.active_app_capabilities("alice", "installed").unwrap();
        assert_eq!(v2_digest, verified_v2.package_digest());
        let _ = store
            .active_app_event_catalog("alice", "installed")
            .unwrap();
        assert_eq!(store.active_release_verify_count(), 2);
        assert_eq!(
            store.active_release_cache.cached_entry_count(),
            1,
            "upgraded generation must replace the previous cache entry"
        );

        // Install a second installation so we test uninstall eviction independently of revocation.
        crate::durable_state::app_state::fixture_installation(&store, "alice", "installed-2");
        let (v1_bytes, v1_publisher) = crate::durable_state::app_state::fixture_event_package();
        let verified_v1 = verify(
            &v1_bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![v1_publisher],
            ),
        )
        .unwrap();
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_v1,
                &v1_bytes,
                StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();
        assert!(store
            .active_app_event_catalog("alice", "installed-2")
            .is_ok());
        assert_eq!(store.active_release_verify_count(), 3);
        assert_eq!(store.active_release_cache.cached_entry_count(), 2);

        // Uninstalling must fail closed immediately and evict only that installation's entry.
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Uninstall {
                    installation_id: "installed-2".into(),
                    expected_generation: 1,
                    now_ms: 19,
                },
            )
            .unwrap();
        assert_eq!(
            store.active_app_event_catalog("alice", "installed-2").err(),
            Some(ActiveReleaseError::NotActive)
        );
        assert_eq!(store.active_release_cache.cached_entry_count(), 1);

        // Revoking publisher trust must fail closed immediately and evict cache.
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Revoke {
                    publisher_id: publisher.publisher_id.clone(),
                    key_id: publisher.key_id.clone(),
                    expected_revision: trust.revision(),
                    decision: TrustDecision {
                        decision_id: "revoke-pub".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: 20,
                },
            )
            .unwrap();
        assert_eq!(
            store.active_app_event_catalog("alice", "installed").err(),
            Some(ActiveReleaseError::Untrusted)
        );
        assert_eq!(store.active_release_cache.cached_entry_count(), 0);
    }
}
