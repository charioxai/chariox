use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(test)]
use std::time::{Duration, Instant};

use crate::provider::AgentEndpointMode;
#[cfg(test)]
use crate::provider::OpenCodeProviderCatalog;

#[derive(Debug, Clone)]
pub(crate) struct TrackedProviderProcess {
    pub(crate) process_id: String,
    pub(crate) pid: Option<u32>,
    // Captured once at launch, never refreshed from a possibly reused PID.
    pub(crate) identity: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
    // The OS-verified endpoint owner, captured once before prompt dispatch.
    pub(crate) endpoint_identity: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
    pub(crate) endpoint_mode: AgentEndpointMode,
    pub(crate) process_label: String,
    pub(crate) started_at_ms: u64,
    pub(crate) owner_provider_run_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProviderProcessTrackingStore {
    inner: Arc<Mutex<ProviderProcessTrackingState>>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProviderProcessTrackingState {
    pub(crate) processes: BTreeMap<String, TrackedProviderProcess>,
    pub(crate) run_processes: BTreeMap<String, String>,
    /// Row 776: background processes an owner's agent asked to keep under its own access after
    /// their parent exits, by provider run. They count as that run's process tree.
    pub(crate) agent_covered:
        BTreeMap<String, Vec<crate::runtime::kernel_access::process::ProcessIdentity>>,
}

impl ProviderProcessTrackingStore {
    /// A starting kernel's store: the runs it adopts from a hot reload keep their covers.
    pub(crate) fn received() -> Self {
        let store = Self::default();
        store.write().agent_covered = crate::hot_reload::take_agent_covered();
        store
    }

    pub(crate) fn read(&self) -> MutexGuard<'_, ProviderProcessTrackingState> {
        self.inner
            .lock()
            .expect("provider process tracking mutex poisoned")
    }

    pub(crate) fn write(&self) -> MutexGuard<'_, ProviderProcessTrackingState> {
        self.inner
            .lock()
            .expect("provider process tracking mutex poisoned")
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> ProviderProcessTrackingState {
        self.read().clone()
    }
}

#[cfg(test)]
#[derive(Debug, Clone)]
struct CachedProviderCatalogEntry {
    cached_at: Instant,
    executable_revision: Option<String>,
    catalog: OpenCodeProviderCatalog,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProviderCatalogCacheStore {
    #[cfg(test)]
    inner: Arc<Mutex<Option<CachedProviderCatalogEntry>>>,
}

impl ProviderCatalogCacheStore {
    #[cfg(test)]
    pub(crate) fn get_fresh_for_revision(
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

    #[cfg(not(test))]
    pub(crate) fn get_fresh_for_revision(
        &self,
        _ttl: std::time::Duration,
        _executable_revision: &str,
    ) -> Option<crate::provider::OpenCodeProviderCatalog> {
        None
    }

    #[cfg(test)]
    pub(crate) fn set(&self, catalog: OpenCodeProviderCatalog) {
        self.set_with_revision(None, catalog);
    }

    #[cfg(test)]
    pub(crate) fn set_with_revision(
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

    pub(crate) fn clear(&self) {
        #[cfg(test)]
        {
            *self
                .inner
                .lock()
                .expect("provider catalog cache mutex poisoned") = None;
        }
    }
}
