use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use super::{build_daemon_health_projection, DaemonHealthProjectionInput};
use crate::runtime::cpu_attribution::{CpuScope, CpuSubsystem};
use crate::runtime::projection::DaemonHealthProjection;

const DAEMON_HEALTH_CACHE_TTL: Duration = Duration::from_secs(1);

struct CachedDaemonHealth {
    projection: DaemonHealthProjection,
    collected_at: Instant,
}

/// Demand-driven TTL cache per kernel: coalesces concurrent refreshes and runs
/// zero background work when nobody reads `GetDaemonHealth`.
#[derive(Clone)]
pub(crate) struct DaemonHealthCache {
    ttl: Duration,
    cached: Arc<RwLock<Option<CachedDaemonHealth>>>,
    refresh_lock: Arc<Mutex<()>>,
}

impl Default for DaemonHealthCache {
    fn default() -> Self {
        Self::with_ttl(DAEMON_HEALTH_CACHE_TTL)
    }
}

impl DaemonHealthCache {
    fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            cached: Arc::new(RwLock::new(None)),
            refresh_lock: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) async fn snapshot(
        &self,
        input: DaemonHealthProjectionInput,
    ) -> DaemonHealthProjection {
        let last_event_id = input.last_event_id;
        if let Some(projection) = self.fresh_cached(last_event_id) {
            return projection;
        }
        let _refresh = self.refresh_lock.lock().await;
        if let Some(projection) = self.fresh_cached(last_event_id) {
            return projection;
        }
        let mut projection = collect(input).await;
        *self
            .cached
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(CachedDaemonHealth {
            projection: projection.clone(),
            collected_at: Instant::now(),
        });
        projection.metadata.last_event_id = last_event_id;
        projection
    }

    fn fresh_cached(&self, last_event_id: u64) -> Option<DaemonHealthProjection> {
        let cached = self
            .cached
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let entry = cached.as_ref()?;
        if entry.collected_at.elapsed() >= self.ttl {
            return None;
        }
        let mut projection = entry.projection.clone();
        projection.metadata.last_event_id = last_event_id;
        Some(projection)
    }
}

async fn collect(input: DaemonHealthProjectionInput) -> DaemonHealthProjection {
    #[cfg(all(test, feature = "test-group-runtime"))]
    tests::COLLECT_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _cpu = CpuScope::enter(CpuSubsystem::Pollers);
        runtime.block_on(build_daemon_health_projection(input))
    })
    .await
    .expect("daemon health collector panicked")
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::local::test_support::LocalRouterTestHarness;
    use crate::local::{GetDaemonHealthRequest, LocalDaemonRequest, LocalDaemonResponse};

    pub(super) static COLLECT_CALLS: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn daemon_health_cache_stops_refreshing_when_idle() {
        let harness = LocalRouterTestHarness::new();
        let before = COLLECT_CALLS.load(Ordering::SeqCst);
        let response = harness
            .dispatch(LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest))
            .expect("GetDaemonHealth should succeed");
        assert!(matches!(response, LocalDaemonResponse::DaemonHealth { .. }));
        let after_first = COLLECT_CALLS.load(Ordering::SeqCst);
        assert!(
            after_first > before,
            "first GetDaemonHealth call should collect a fresh snapshot"
        );
        // Immediate repeat within the 1s TTL hits cache without re-collecting.
        let _ = harness
            .dispatch(LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest))
            .expect("cached GetDaemonHealth should succeed");
        assert_eq!(
            COLLECT_CALLS.load(Ordering::SeqCst),
            after_first,
            "repeat call within TTL should reuse cached snapshot"
        );
        // Wait well past two 1s intervals with zero callers; an eternal background
        // loop keeps refreshing while a demand-driven TTL cache stays silent.
        std::thread::sleep(Duration::from_millis(2_400));
        let after_idle = COLLECT_CALLS.load(Ordering::SeqCst);
        assert_eq!(
            after_idle, after_first,
            "DaemonHealthCache must not run background refreshes when idle (collected {} extra times)",
            after_idle - after_first
        );
        // After TTL expiry, the next caller triggers exactly one fresh refresh.
        let _ = harness
            .dispatch(LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest))
            .expect("post-TTL GetDaemonHealth should succeed");
        assert_eq!(
            COLLECT_CALLS.load(Ordering::SeqCst),
            after_first + 1,
            "call after TTL expiry should collect once on demand"
        );
    }
}
