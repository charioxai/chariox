//! Registry signals for machine-level account discovery.
//!
//! The registry is the one place every authentication change passes through, so
//! it also tells the kernel when the account part of a client catalog changed.
//! A location a profile was created from is remembered here so that removing a
//! discovered profile is never undone by the next discovery pass. A location
//! without a usable login is not remembered: it is probed again, with backoff.

use super::*;
use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};

// Incremental reads still notice newly installed providers on long-lived clients.
const DISCOVERY_RECHECK: std::time::Duration = std::time::Duration::from_secs(300);

/// The first retry of a location without a usable login; each failure doubles it.
const PROBE_BACKOFF_BASE_MS: u64 = 60 * 1000;
const PROBE_BACKOFF_MAX_MS: u64 = 30 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SeenMachineLocation {
    provider: String,
    path: PathBuf,
}

impl SeenMachineLocation {
    /// Links remember the canonical path, so a symlinked candidate must match it.
    fn new(provider: &str, path: &Path) -> Self {
        Self {
            provider: provider.to_string(),
            path: std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        }
    }
}

struct FailedProbes {
    count: u32,
    retry_at_ms: u64,
}

/// Restarting the kernel probes every location once more.
#[derive(Default)]
pub struct ProbeBackoff {
    failed: Mutex<HashMap<SeenMachineLocation, FailedProbes>>,
}

impl ProbeBackoff {
    fn failed(&self) -> std::sync::MutexGuard<'_, HashMap<SeenMachineLocation, FailedProbes>> {
        self.failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn due(&self, location: &SeenMachineLocation, now_ms: u64) -> bool {
        self.failed()
            .get(location)
            .is_none_or(|failed| now_ms >= failed.retry_at_ms)
    }

    fn record_failure(&self, location: SeenMachineLocation, now_ms: u64) {
        let mut failed = self.failed();
        let entry = failed.entry(location).or_insert(FailedProbes {
            count: 0,
            retry_at_ms: 0,
        });
        entry.count = entry.count.saturating_add(1);
        let delay = PROBE_BACKOFF_BASE_MS
            .saturating_mul(1 << (entry.count - 1).min(16))
            .min(PROBE_BACKOFF_MAX_MS);
        entry.retry_at_ms = now_ms.saturating_add(delay);
    }
}

/// Counts changes to what clients show about who is signed in, not usage ticks.
pub struct AuthChanges {
    revision: AtomicU64,
    digest: Mutex<u64>,
    changed: tokio::sync::Notify,
    discovery_requested: tokio::sync::Notify,
    last_discovery_request: Mutex<Option<std::time::Instant>>,
    #[cfg(any(test, feature = "test-support"))]
    discovery_request_seq: AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    discovery_completed_seq: AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    discovery_pass_done: tokio::sync::Notify,
}

impl AuthChanges {
    pub fn new(document: &RegistryDocument) -> Self {
        Self {
            revision: AtomicU64::new(0),
            digest: Mutex::new(auth_digest(document)),
            changed: tokio::sync::Notify::new(),
            discovery_requested: tokio::sync::Notify::new(),
            last_discovery_request: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            discovery_request_seq: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            discovery_completed_seq: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            discovery_pass_done: tokio::sync::Notify::new(),
        }
    }

    pub fn observe(&self, document: &RegistryDocument) {
        let digest = auth_digest(document);
        let mut previous = self
            .digest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *previous == digest {
            return;
        }
        *previous = digest;
        self.revision.fetch_add(1, Ordering::AcqRel);
        self.changed.notify_waiters();
    }
}

fn auth_digest(document: &RegistryDocument) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for stored in &document.profiles {
        let profile = &stored.public;
        profile.owner_user_id.hash(&mut hasher);
        profile.provider.hash(&mut hasher);
        profile.profile_id.hash(&mut hasher);
        profile.is_default.hash(&mut hasher);
        format!("{:?}", profile.auth_state).hash(&mut hasher);
        profile.identity_summary.hash(&mut hasher);
        stored.provider_account_id.hash(&mut hasher);
    }
    hasher.finish()
}

impl RegistryDocument {
    /// True when the location was not remembered before.
    pub fn remember_machine_location(&mut self, provider: &str, path: &Path) -> bool {
        let seen = SeenMachineLocation::new(provider, path);
        if self.seen_machine_locations.contains(&seen) {
            return false;
        }
        self.seen_machine_locations.push(seen);
        true
    }
}

impl ProviderAccountProfileRegistry {
    pub fn auth_revision(&self) -> u64 {
        self.auth_changes.revision.load(Ordering::Acquire)
    }

    pub async fn wait_for_auth_change_after(&self, revision: u64) {
        loop {
            let notified = self.auth_changes.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.auth_revision() != revision {
                return;
            }
            notified.await;
        }
    }

    /// Ask the kernel to look for provider logins again; the kernel decides when.
    pub fn request_discovery(&self, cold_open: bool) {
        let mut last = self
            .auth_changes
            .last_discovery_request
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !cold_open && last.is_some_and(|at| at.elapsed() < DISCOVERY_RECHECK) {
            return;
        }
        *last = Some(std::time::Instant::now());
        #[cfg(any(test, feature = "test-support"))]
        self.auth_changes
            .discovery_request_seq
            .fetch_add(1, Ordering::AcqRel);
        self.auth_changes.discovery_requested.notify_one();
    }

    pub async fn wait_for_discovery_request(&self) {
        self.auth_changes.discovery_requested.notified().await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_discovery_recheck_for_test(&self) {
        *self
            .auth_changes
            .last_discovery_request
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.mark_discovery_pass_completed_for_test(self.discovery_request_seq_for_test());
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn discovery_request_seq_for_test(&self) -> u64 {
        self.auth_changes
            .discovery_request_seq
            .load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_discovery_pass_completed_for_test(&self, target_seq: u64) {
        let mut current = self
            .auth_changes
            .discovery_completed_seq
            .load(Ordering::Acquire);
        while current < target_seq {
            match self
                .auth_changes
                .discovery_completed_seq
                .compare_exchange_weak(current, target_seq, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        self.auth_changes.discovery_pass_done.notify_waiters();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_requested_discovery_passes_for_test(&self) {
        let target = self.discovery_request_seq_for_test();
        loop {
            let notified = self.auth_changes.discovery_pass_done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self
                .auth_changes
                .discovery_completed_seq
                .load(Ordering::Acquire)
                >= target
            {
                return;
            }
            notified.await;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn age_profile_observations_for_test(&self, age_ms: u64) {
        let aged = crate::session::unix_epoch_ms().saturating_sub(age_ms);
        let mut document = self.write_document().unwrap();
        for stored in &mut document.profiles {
            stored.public.last_validated_at_ms = Some(aged);
            if stored.public.usage.observed_at_ms.is_some() {
                stored.public.usage.observed_at_ms = Some(aged);
            }
            for meter in &mut stored.public.usage.meters {
                meter.observed_at_ms = aged;
            }
        }
        self.persist_locked(&document).unwrap();
    }

    /// Whether discovery should probe a machine location now. A location a profile
    /// was created from is never probed again, so removing that profile stands; one
    /// whose last probe found no usable login waits for its backoff.
    pub fn machine_location_due(
        &self,
        provider: &str,
        path: &Path,
        now_ms: u64,
    ) -> Result<bool, DaemonError> {
        let location = SeenMachineLocation::new(normalize_provider(provider)?, path);
        if self
            .read_document()?
            .seen_machine_locations
            .contains(&location)
        {
            return Ok(false);
        }
        Ok(self.probe_backoff.due(&location, now_ms))
    }

    /// Undo a link discovery made from `root` whose login turned out unusable.
    /// Unlike `remove_registration`, which is the user's decision, this forgets the
    /// location, so a login that appears there later is found.
    pub fn withdraw_discovered_link(
        &self,
        owner_user_id: &str,
        provider: &str,
        profile_id: &str,
        root: &Path,
        now_ms: u64,
    ) -> Result<(), DaemonError> {
        let provider = normalize_provider(provider)?;
        let mut document = self.write_document()?;
        let index = resolved_profile_index(&document, owner_user_id, provider, profile_id)?;
        take_registration(&mut document, owner_user_id, provider, index);
        let location = SeenMachineLocation::new(provider, root);
        document
            .seen_machine_locations
            .retain(|seen| *seen != location);
        self.probe_backoff.record_failure(location, now_ms);
        self.persist_locked(&document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn row1435_incremental_discovery_resumes_after_backoff() {
        let temp = crate::test_support::TestTempDir::new("discovery-recheck");
        let registry =
            ProviderAccountProfileRegistry::open(temp.path().join("profiles.json")).unwrap();
        registry.request_discovery(true);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            registry.wait_for_discovery_request(),
        )
        .await
        .expect("cold open triggers discovery");
        *registry.auth_changes.last_discovery_request.lock().unwrap() =
            Some(std::time::Instant::now() - DISCOVERY_RECHECK);
        registry.request_discovery(false);
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            registry.wait_for_discovery_request(),
        )
        .await
        .expect("incremental reader must eventually rediscover providers");
    }
}
