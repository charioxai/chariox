use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(any(test, feature = "test-support"))]
use std::time::{Duration, Instant};

use crate::provider::AgentEndpointMode;
#[cfg(any(test, feature = "test-support"))]
use crate::provider::OpenCodeProviderCatalog;

#[derive(Debug, Clone)]
pub struct TrackedProviderProcess {
    pub process_id: String,
    pub pid: Option<u32>,
    // Captured once at launch, never refreshed from a possibly reused PID.
    pub identity: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
    // The OS-verified endpoint owner, captured once before prompt dispatch.
    pub endpoint_identity: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
    pub endpoint_mode: AgentEndpointMode,
    pub process_label: String,
    pub started_at_ms: u64,
    pub owner_provider_run_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ProviderProcessTrackingStore {
    inner: Arc<Mutex<ProviderProcessTrackingState>>,
}

#[derive(Debug, Clone, Default)]
pub struct ProviderProcessTrackingState {
    pub processes: BTreeMap<String, TrackedProviderProcess>,
    pub run_processes: BTreeMap<String, String>,
    /// Row 776: background processes an owner's agent asked to keep under its own access after
    /// their parent exits, by provider run. They count as that run's process tree.
    pub agent_covered:
        BTreeMap<String, Vec<crate::runtime::kernel_access::process::ProcessIdentity>>,
}

impl ProviderProcessTrackingStore {
    /// A starting kernel's store: the runs it adopts from a hot reload keep their covers.
    pub fn received() -> Self {
        let store = Self::default();
        store.write().agent_covered = crate::hot_reload::take_agent_covered();
        store
    }

    pub fn read(&self) -> MutexGuard<'_, ProviderProcessTrackingState> {
        self.inner
            .lock()
            .expect("provider process tracking mutex poisoned")
    }

    pub fn write(&self) -> MutexGuard<'_, ProviderProcessTrackingState> {
        self.inner
            .lock()
            .expect("provider process tracking mutex poisoned")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn snapshot(&self) -> ProviderProcessTrackingState {
        self.read().clone()
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone)]
struct CachedProviderCatalogEntry {
    cached_at: Instant,
    executable_revision: Option<String>,
    catalog: OpenCodeProviderCatalog,
}

#[derive(Debug, Clone, Default)]
pub struct ProviderCatalogCacheStore {
    #[cfg(any(test, feature = "test-support"))]
    inner: Arc<Mutex<Option<CachedProviderCatalogEntry>>>,
}

impl ProviderCatalogCacheStore {
    #[cfg(any(test, feature = "test-support"))]
    pub fn get_fresh_for_revision(
        &self,
        ttl: Duration,
        executable_revision: &str,
    ) -> Option<OpenCodeProviderCatalog> {
        let cache = self
            .inner
            .lock()
            .expect("provider catalog cache mutex poisoned");
        let Some(entry) = &*cache else {
            return None;
        };
        if entry
            .executable_revision
            .as_deref()
            .is_some_and(|stored| stored != executable_revision)
        {
            return None;
        }
        (entry.cached_at.elapsed() < ttl).then(|| entry.catalog.clone())
    }

    #[cfg(not(any(test, feature = "test-support")))]
    pub fn get_fresh_for_revision(
        &self,
        _ttl: std::time::Duration,
        _executable_revision: &str,
    ) -> Option<crate::provider::OpenCodeProviderCatalog> {
        None
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set(&self, catalog: OpenCodeProviderCatalog) {
        self.set_with_revision(None, catalog);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_with_revision(
        &self,
        executable_revision: Option<String>,
        catalog: OpenCodeProviderCatalog,
    ) {
        *self
            .inner
            .lock()
            .expect("provider catalog cache mutex poisoned") = Some(CachedProviderCatalogEntry {
            cached_at: Instant::now(),
            executable_revision,
            catalog,
        });
    }

    pub fn clear(&self) {
        #[cfg(any(test, feature = "test-support"))]
        {
            *self
                .inner
                .lock()
                .expect("provider catalog cache mutex poisoned") = None;
        }
    }
}
