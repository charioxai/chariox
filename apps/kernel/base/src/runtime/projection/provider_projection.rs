use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use crate::provider::{
    OpenCodeProviderCatalog, ProviderClientInterface, ProviderProcessInfo, ProviderRunState,
    RuntimeProviderRun,
};
use crate::session::RuntimeSession;

use super::{
    ProviderCatalogHealthSnapshot, ProviderRunAgentBindingConflict, ProviderRunHealthSnapshot,
    ProviderRunIdentityIssue, ProviderRunSessionPointerIssue, ProviderRunTerminalDiagnosticIssue,
};

#[cfg(any(test, feature = "test-support"))]
type LeasedProviderRunProbe = Arc<dyn Fn(&str) + Send + Sync + 'static>;

#[derive(Clone, Default)]
pub struct ProviderRunProjectionStore {
    runs: Arc<StdMutex<HashMap<String, RuntimeProviderRun>>>,
    leased_provider_run_ids: Arc<StdMutex<HashSet<String>>>,
    catalog_changes: crate::runtime::runtime_tool_catalog::RuntimeToolCatalogChanges,
    run_changes: Arc<tokio::sync::Notify>,
    #[cfg(any(test, feature = "test-support"))]
    leased_provider_run_probe: Arc<StdMutex<Option<LeasedProviderRunProbe>>>,
}

impl ProviderRunProjectionStore {
    pub fn run_change_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.run_changes.notified()
    }

    pub fn catalog_changes(
        &self,
    ) -> &crate::runtime::runtime_tool_catalog::RuntimeToolCatalogChanges {
        &self.catalog_changes
    }
    pub fn mark_leased_provider_run(&self, provider_run_id: &str) {
        self.leased_provider_run_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(provider_run_id.to_string());
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn notify_leased_provider_run_pre_spawn(&self, provider_run_id: &str) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(probe) = self
            .leased_provider_run_probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            probe(provider_run_id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn install_leased_provider_run_probe(&self, probe: impl Fn(&str) + Send + Sync + 'static) {
        *self
            .leased_provider_run_probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(probe));
    }

    pub fn is_leased_provider_run(&self, provider_run_id: &str) -> bool {
        self.leased_provider_run_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(provider_run_id)
    }

    pub fn get(&self, provider_run_id: &str) -> Option<RuntimeProviderRun> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider_run_id)
            .cloned()
    }

    pub fn active_runs_by_runtime_mcp_auth_token(
        &self,
        auth_token: &str,
    ) -> Vec<RuntimeProviderRun> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|run| {
                run.runtime_mcp_auth_token() == Some(auth_token)
                    && run.state() != ProviderRunState::Ended
            })
            .cloned()
            .collect()
    }

    pub fn get_for_agent(&self, session_id: &str, agent_id: &str) -> Option<RuntimeProviderRun> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|run| {
                run.session_id() == session_id
                    && run.agent_instance_id() == Some(agent_id)
                    && run.state() != crate::provider::ProviderRunState::Ended
            })
            .max_by(|left, right| left.active_selection_cmp(right))
            .cloned()
    }

    pub fn list_for_session(&self, session_id: &str) -> Vec<RuntimeProviderRun> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|run| run.session_id() == session_id)
            .cloned()
            .collect()
    }

    pub fn list(&self) -> Vec<RuntimeProviderRun> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    pub fn update(&self, run: RuntimeProviderRun) {
        let run_id = run.id().to_owned();
        let ended = run.state() == ProviderRunState::Ended;
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Ended is terminal for a launch generation. A delayed spawn/output
        // callback must not revive the projection after archive stopped it.
        if runs.get(&run_id).is_some_and(|previous| {
            previous.state() == ProviderRunState::Ended
                && !ended
                && previous.started_at_ms() == run.started_at_ms()
        }) {
            return;
        }
        let changed = runs.get(&run_id).is_some_and(|previous| {
            previous.remote_extension_manifest() != run.remote_extension_manifest()
        });
        runs.insert(run_id.clone(), run);
        drop(runs);
        self.run_changes.notify_waiters();
        if ended {
            self.catalog_changes.close(&run_id);
        } else if changed {
            self.catalog_changes.invalidate(&run_id);
        }
    }

    pub fn retire_leased_agent_runs(
        &self,
        session_id: &str,
        agent_id: &str,
        leased_agent_id: &str,
    ) {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut retired = Vec::new();
        for run in runs.values_mut() {
            if run.session_id() == session_id
                && run.agent_instance_id() == Some(agent_id)
                && run.state() != ProviderRunState::Ended
                && crate::provider::worker_provider_run_id_from_projected_leased_id(
                    leased_agent_id,
                    run.id(),
                )
                .is_some()
            {
                run.mark_ended();
                retired.push(run.id().to_string());
            }
        }
        drop(runs);
        for run_id in retired {
            self.catalog_changes.close(&run_id);
        }
    }

    pub fn update_remote_snapshot(&self, run: RuntimeProviderRun) -> RuntimeProviderRun {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(current) = runs.get(run.id()) {
            if current.state() == ProviderRunState::Ended
                || (run.state() == ProviderRunState::Starting
                    && current.state() != ProviderRunState::Starting)
            {
                return current.clone();
            }
        }
        // The remote projection admission check has already selected this run.
        // A replacement retires the previous projection for this lease/agent;
        // worker snapshots only describe the newly selected run.
        if run.state() != ProviderRunState::Ended {
            if let (Some((lease_id, _)), Some(agent_id)) = (
                run.id()
                    .strip_prefix("leased:")
                    .and_then(|id| id.split_once(':')),
                run.agent_instance_id(),
            ) {
                let prefix = format!("leased:{lease_id}:");
                for current in runs.values_mut() {
                    if current.id() != run.id()
                        && current.id().starts_with(&prefix)
                        && current.session_id() == run.session_id()
                        && current.agent_instance_id() == Some(agent_id)
                    {
                        current.mark_ended();
                    }
                }
            }
        }
        runs.insert(run.id().to_string(), run.clone());
        run
    }

    pub fn health_snapshot(&self, sessions: Vec<RuntimeSession>) -> ProviderRunHealthSnapshot {
        provider_run_health_snapshot(self.list(), sessions)
    }
}

fn provider_run_health_snapshot(
    runs: Vec<RuntimeProviderRun>,
    sessions: Vec<RuntimeSession>,
) -> ProviderRunHealthSnapshot {
    let session_agents = sessions
        .iter()
        .map(|session| {
            (
                session.id().to_string(),
                session
                    .agents()
                    .iter()
                    .map(|agent| agent.id().to_string())
                    .collect::<BTreeSet<_>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let runs_by_id = runs
        .iter()
        .map(|run| (run.id().to_string(), run))
        .collect::<BTreeMap<_, _>>();

    let mut active_runs = 0;
    let mut chariox_active_runs = 0;
    let mut native_tui_active_runs = 0;
    let mut active_chariox_bindings: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut active_native_tui_bindings: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut active_agent_bindings: BTreeMap<(String, String), Vec<(String, &'static str)>> =
        BTreeMap::new();
    let mut orphaned_active_runs = Vec::new();
    let mut terminal_diagnostics = Vec::new();

    for run in &runs {
        if run.state() == ProviderRunState::Ended {
            continue;
        }
        active_runs += 1;
        if let Some(diagnostic) = run.terminal_diagnostic() {
            terminal_diagnostics.push(ProviderRunTerminalDiagnosticIssue {
                provider_run_id: run.id().to_string(),
                session_id: run.session_id().to_string(),
                agent_id: run.agent_instance_id().map(str::to_string),
                provider: run.provider().to_string(),
                state: format!("{:?}", run.state()),
                diagnostic: diagnostic.to_string(),
            });
        }
        match run.client_interface() {
            ProviderClientInterface::Chariox => {
                chariox_active_runs += 1;
                if let Some(agent_id) = run.agent_instance_id() {
                    active_chariox_bindings
                        .entry((run.session_id().to_string(), agent_id.to_string()))
                        .or_default()
                        .push(run.id().to_string());
                }
            }
            ProviderClientInterface::NativeTui => {
                native_tui_active_runs += 1;
                if let Some(agent_id) = run.agent_instance_id() {
                    active_native_tui_bindings
                        .entry((run.session_id().to_string(), agent_id.to_string()))
                        .or_default()
                        .push(run.id().to_string());
                }
            }
        }
        if let Some(agent_id) = run.agent_instance_id() {
            active_agent_bindings
                .entry((run.session_id().to_string(), agent_id.to_string()))
                .or_default()
                .push((
                    run.id().to_string(),
                    provider_client_interface_key(run.client_interface()),
                ));
        }
        match session_agents.get(run.session_id()) {
            None => orphaned_active_runs.push(ProviderRunIdentityIssue {
                provider_run_id: run.id().to_string(),
                session_id: run.session_id().to_string(),
                agent_id: run.agent_instance_id().map(str::to_string),
                details: "provider run points at a missing session".to_string(),
            }),
            Some(agents) => {
                if let Some(agent_id) = run.agent_instance_id() {
                    if !agents.contains(agent_id) {
                        orphaned_active_runs.push(ProviderRunIdentityIssue {
                            provider_run_id: run.id().to_string(),
                            session_id: run.session_id().to_string(),
                            agent_id: Some(agent_id.to_string()),
                            details: "provider run points at an agent outside its session"
                                .to_string(),
                        });
                    }
                }
            }
        }
    }

    let duplicate_chariox_agent_bindings = active_chariox_bindings
        .into_iter()
        .filter_map(|((session_id, agent_id), mut provider_run_ids)| {
            provider_run_ids.sort();
            (provider_run_ids.len() > 1).then_some(ProviderRunAgentBindingConflict {
                session_id,
                agent_id,
                provider_run_ids,
            })
        })
        .collect();

    let duplicate_native_tui_agent_bindings = active_native_tui_bindings
        .into_iter()
        .filter_map(|((session_id, agent_id), mut provider_run_ids)| {
            provider_run_ids.sort();
            (provider_run_ids.len() > 1).then_some(ProviderRunAgentBindingConflict {
                session_id,
                agent_id,
                provider_run_ids,
            })
        })
        .collect();

    let multi_interface_agent_bindings = active_agent_bindings
        .into_iter()
        .filter_map(|((session_id, agent_id), bindings)| {
            let interfaces = bindings
                .iter()
                .map(|(_, client_interface)| *client_interface)
                .collect::<BTreeSet<_>>();
            if bindings.len() <= 1 || interfaces.len() <= 1 {
                return None;
            }
            let mut provider_run_ids = bindings
                .into_iter()
                .map(|(provider_run_id, client_interface)| {
                    format!("{provider_run_id}:{client_interface}")
                })
                .collect::<Vec<_>>();
            provider_run_ids.sort();
            Some(ProviderRunAgentBindingConflict {
                session_id,
                agent_id,
                provider_run_ids,
            })
        })
        .collect();

    let session_active_run_mismatches = sessions
        .iter()
        .filter_map(|session| {
            let active_provider_run_id = session.active_provider_run_id()?;
            let Some(run) = runs_by_id.get(active_provider_run_id) else {
                return Some(ProviderRunSessionPointerIssue {
                    session_id: session.id().to_string(),
                    active_provider_run_id: Some(active_provider_run_id.to_string()),
                    details: "active provider run is not projected".to_string(),
                });
            };
            if run.session_id() != session.id() {
                return Some(ProviderRunSessionPointerIssue {
                    session_id: session.id().to_string(),
                    active_provider_run_id: Some(active_provider_run_id.to_string()),
                    details: format!("active provider run points at session {}", run.session_id()),
                });
            }
            if run.state() == ProviderRunState::Ended {
                return Some(ProviderRunSessionPointerIssue {
                    session_id: session.id().to_string(),
                    active_provider_run_id: Some(active_provider_run_id.to_string()),
                    details: "active provider run is ended".to_string(),
                });
            }
            if let (Some(focused_agent_id), Some(run_agent_id)) =
                (session.focused_agent_id(), run.agent_instance_id())
            {
                if focused_agent_id != run_agent_id {
                    let focused_agent_has_live_run = runs.iter().any(|candidate| {
                        candidate.session_id() == session.id()
                            && candidate.state() != ProviderRunState::Ended
                            && candidate.agent_instance_id() == Some(focused_agent_id)
                    });
                    if !focused_agent_has_live_run {
                        return Some(ProviderRunSessionPointerIssue {
                            session_id: session.id().to_string(),
                            active_provider_run_id: Some(active_provider_run_id.to_string()),
                            details: format!(
                                "active provider run points at agent {run_agent_id}, focused agent is {focused_agent_id}"
                            ),
                        });
                    }
                }
            }
            None
        })
        .collect();

    ProviderRunHealthSnapshot {
        projected_runs: runs.len(),
        active_runs,
        chariox_active_runs,
        native_tui_active_runs,
        terminal_diagnostics,
        duplicate_chariox_agent_bindings,
        duplicate_native_tui_agent_bindings,
        multi_interface_agent_bindings,
        orphaned_active_runs,
        session_active_run_mismatches,
    }
}

fn provider_client_interface_key(client_interface: ProviderClientInterface) -> &'static str {
    match client_interface {
        ProviderClientInterface::Chariox => "chariox",
        ProviderClientInterface::NativeTui => "native_tui",
    }
}

#[derive(Clone, Default)]
pub struct ProviderProcessProjectionStore {
    processes: Arc<StdMutex<Option<Vec<ProviderProcessInfo>>>>,
}

impl ProviderProcessProjectionStore {
    pub fn list(&self, provider: Option<&str>) -> Option<Vec<ProviderProcessInfo>> {
        let processes = self
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        Some(filter_provider_processes(processes, provider))
    }

    pub fn update_list(&self, processes: Vec<ProviderProcessInfo>) {
        *self
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(processes);
    }

    pub fn invalidate(&self) {
        *self
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

fn filter_provider_processes(
    processes: Vec<ProviderProcessInfo>,
    provider: Option<&str>,
) -> Vec<ProviderProcessInfo> {
    let Some(provider) = provider else {
        return processes;
    };
    processes
        .into_iter()
        .filter(|process| process.provider == provider)
        .collect()
}

/// Whether a failed background discovery is kept for its scope. Only an agent's own discovery
/// (`held_catalog`) reads it back; a client's read can name any scope, so its failure is not
/// kept and unknown scopes cannot accumulate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKept {
    ForAgentDiscovery,
    No,
}

#[derive(Clone, Default)]
pub struct ProviderCatalogProjectionStore {
    load_locks: Arc<StdMutex<BTreeMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>>,
    catalogs: Arc<StdMutex<BTreeMap<String, CachedProviderCatalogProjection>>>,
    // Only the broad local scope can start discovery on a first page. Remember
    // the last attempt even when the provider failed to produce a catalog.
    initial_discovery: Arc<StdMutex<BTreeMap<String, String>>>,
    changes: Arc<tokio::sync::Notify>,
    revision: Arc<std::sync::atomic::AtomicU64>,
    /// Scopes whose background discovery runs, and whether an agent's own discovery reads its
    /// failure back. Joining and finishing take this lock, so a failure is kept exactly when
    /// an agent joined before the discovery ended.
    refresh_in_progress: Arc<StdMutex<BTreeMap<String, FailureKept>>>,
    /// Scopes currently hydrating from stored caches only (zero provider spawns).
    /// Kept separate from `refresh_in_progress` so passive hydration never swallows
    /// a concurrent live picker or agent refresh for the same scope.
    stored_hydration_in_progress: Arc<StdMutex<BTreeSet<String>>>,
    #[cfg(any(test, feature = "test-support"))]
    refresh_finished: Arc<tokio::sync::Notify>,
    generation: Arc<std::sync::atomic::AtomicU64>,
    /// How the last completed discovery of a scope failed, until one succeeds: a caller that
    /// never waits for discovery is told why instead of being told to wait again.
    load_failures: Arc<StdMutex<BTreeMap<String, String>>>,
    #[cfg(any(test, feature = "test-support"))]
    on_invalidate_failures_lock_contended: Arc<StdMutex<Option<std::sync::mpsc::Sender<()>>>>,
}

#[derive(Clone)]
struct CachedProviderCatalogProjection {
    cached_at: Instant,
    #[cfg(any(test, feature = "test-support"))]
    aged_by: Duration,
    generation: u64,
    executable_revision: Option<String>,
    catalog: OpenCodeProviderCatalog,
    /// The kernel's own warm-up copy: it answers from memory but is never fresh,
    /// so the first client read revalidates it.
    provisional: bool,
}

impl CachedProviderCatalogProjection {
    fn age(&self) -> Duration {
        let mut age = self.cached_at.elapsed();
        #[cfg(any(test, feature = "test-support"))]
        {
            age = age.saturating_add(self.aged_by);
        }
        age
    }
}

impl ProviderCatalogProjectionStore {
    // Coalesce one scope without making an unrelated account wait for its native server.
    pub async fn lock_load(&self, cache_key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .load_locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            locks.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = locks.get(cache_key).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(cache_key.into(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn get_scoped(&self, cache_key: &str, ttl: Duration) -> Option<OpenCodeProviderCatalog> {
        self.get_scoped_inner(cache_key, ttl, None)
    }

    pub fn get_scoped_for_revision(
        &self,
        cache_key: &str,
        ttl: Duration,
        executable_revision: &str,
    ) -> Option<OpenCodeProviderCatalog> {
        self.get_scoped_inner(cache_key, ttl, Some(executable_revision))
    }

    fn get_scoped_inner(
        &self,
        cache_key: &str,
        ttl: Duration,
        executable_revision: Option<&str>,
    ) -> Option<OpenCodeProviderCatalog> {
        let cached = self
            .catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cache_key)
            .cloned()?;
        if executable_revision.is_some_and(|current| {
            cached
                .executable_revision
                .as_deref()
                .is_some_and(|stored| stored != current)
        }) {
            return None;
        }
        if !cached.provisional
            && cached.generation == self.invalidation_generation()
            && cached.age() < ttl
        {
            Some(cached.catalog)
        } else {
            None
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn update(&self, catalog: OpenCodeProviderCatalog) {
        self.update_scoped("", catalog);
    }

    pub fn invalidation_generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn change_sequence(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }

    fn changed(&self) {
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.changes.notify_waiters();
    }

    pub async fn wait_for_change_after(&self, sequence: u64) {
        loop {
            let notified = self.changes.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.change_sequence() != sequence {
                return;
            }
            notified.await;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn update_scoped(&self, cache_key: &str, catalog: OpenCodeProviderCatalog) {
        let changed = {
            let mut catalogs = self
                .catalogs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = catalogs
                .get(cache_key)
                .is_none_or(|previous| previous.catalog != catalog);
            catalogs.insert(
                cache_key.to_string(),
                CachedProviderCatalogProjection {
                    cached_at: Instant::now(),
                    #[cfg(any(test, feature = "test-support"))]
                    aged_by: Duration::ZERO,
                    generation: self.invalidation_generation(),
                    executable_revision: None,
                    catalog,
                    provisional: false,
                },
            );
            changed
        };
        if changed {
            self.changed();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn age_all_for_test(&self, age: Duration) {
        let mut catalogs = self
            .catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in catalogs.values_mut() {
            entry.aged_by = entry.aged_by.saturating_add(age);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn any_refresh_in_flight(&self) -> bool {
        let live_running = !self
            .refresh_in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let stored_running = !self
            .stored_hydration_in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        live_running || stored_running
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_refreshes_to_finish(&self) {
        loop {
            let notified = self.refresh_finished.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.any_refresh_in_flight() {
                return;
            }
            notified.await;
        }
    }

    pub fn cached(&self) -> Option<OpenCodeProviderCatalog> {
        self.cached_scoped("")
    }

    /// Warming an unchanged provisional copy twice buys nothing. Ordinary
    /// reads still revalidate provisional copies and enforce their own TTL.
    pub fn warmed_at(&self, cache_key: &str, executable_revision: &str) -> Option<Instant> {
        self.catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cache_key)
            .filter(|entry| {
                entry.generation == self.invalidation_generation()
                    && entry.executable_revision.as_deref() == Some(executable_revision)
            })
            .map(|entry| entry.cached_at)
    }

    pub fn claim_initial_discovery(&self, cache_key: &str, revision: &str) -> bool {
        let mut attempts = self
            .initial_discovery
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if attempts.get(cache_key).is_some_and(|last| last == revision) {
            return false;
        }
        attempts.insert(cache_key.to_owned(), revision.to_owned());
        true
    }

    pub fn cached_scoped(&self, cache_key: &str) -> Option<OpenCodeProviderCatalog> {
        self.catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cache_key)
            .map(|cached| cached.catalog.clone())
    }

    pub fn cached_scoped_for_revision(
        &self,
        cache_key: &str,
        executable_revision: &str,
    ) -> Option<OpenCodeProviderCatalog> {
        self.catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cache_key)
            .filter(|cached| {
                cached
                    .executable_revision
                    .as_deref()
                    .is_none_or(|stored| stored == executable_revision)
            })
            .map(|cached| cached.catalog.clone())
    }

    /// Returns any held catalog for `cache_key` whose generation and
    /// executable/account revision still match, regardless of age or warmup
    /// provisional status. Passive snapshot reads (unlock / returning page)
    /// use this so unlocking never starts a provider server; opening the model
    /// choice (`GetProviderCatalog`) still revalidates provisional copies.
    pub fn cached_valid_for_revision(
        &self,
        cache_key: &str,
        executable_revision: &str,
    ) -> Option<OpenCodeProviderCatalog> {
        self.catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cache_key)
            .filter(|cached| {
                cached.generation == self.invalidation_generation()
                    && cached
                        .executable_revision
                        .as_deref()
                        .is_none_or(|stored| stored == executable_revision)
            })
            .map(|cached| cached.catalog.clone())
    }

    /// Records that a background discovery of `cache_key`, started under `generation`, failed.
    /// A discovery against settings an account change has since replaced says nothing about
    /// the new ones, so its failure is dropped. Checked under the failures lock, which
    /// `invalidate` also takes to clear them, so an account change never keeps an old failure.
    fn record_load_failure(&self, cache_key: &str, error: String, generation: u64) {
        let mut failures = self
            .load_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if generation == self.invalidation_generation() {
            failures.insert(cache_key.to_string(), error);
        }
    }

    /// A discovery of `cache_key` produced a list: its last failure no longer applies.
    pub fn clear_load_failure(&self, cache_key: &str) {
        self.load_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(cache_key);
    }

    pub fn load_failure(&self, cache_key: &str) -> Option<String> {
        self.load_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(cache_key)
            .cloned()
    }

    /// Starts a passive stored-only hydration of `cache_key`, or returns `None` if one is already
    /// running. Separate from `refresh_in_progress` so a passive read never swallows live
    /// discovery for the same scope.
    pub fn begin_stored_hydration(&self, cache_key: &str) -> Option<u64> {
        let mut running = self
            .stored_hydration_in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !running.insert(cache_key.to_string()) {
            return None;
        }
        Some(self.invalidation_generation())
    }

    pub fn finish_stored_hydration(&self, cache_key: &str, generation: u64) {
        self.stored_hydration_in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(cache_key);
        #[cfg(any(test, feature = "test-support"))]
        self.refresh_finished.notify_waiters();
        if generation != self.invalidation_generation() {
            self.changed();
        }
    }

    /// Starts a background discovery of `cache_key`, or joins the one that runs. An agent's
    /// discovery that joins marks the running one to keep its failure.
    pub fn begin_refresh(&self, cache_key: &str, failure_kept: FailureKept) -> Option<u64> {
        let mut running = self
            .refresh_in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match running.entry(cache_key.to_string()) {
            std::collections::btree_map::Entry::Occupied(mut joined) => {
                if failure_kept == FailureKept::ForAgentDiscovery {
                    joined.insert(failure_kept);
                }
                None
            }
            std::collections::btree_map::Entry::Vacant(started) => {
                started.insert(failure_kept);
                Some(self.invalidation_generation())
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn update_scoped_if_generation(
        &self,
        cache_key: &str,
        catalog: OpenCodeProviderCatalog,
        generation: u64,
    ) -> bool {
        self.update_scoped_for_revision_if_generation(cache_key, catalog, generation, None)
    }

    pub fn update_scoped_for_revision_if_generation(
        &self,
        cache_key: &str,
        catalog: OpenCodeProviderCatalog,
        generation: u64,
        executable_revision: Option<String>,
    ) -> bool {
        if self.generation.load(std::sync::atomic::Ordering::Acquire) != generation {
            return false;
        }
        let mut cached = self
            .catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.generation.load(std::sync::atomic::Ordering::Acquire) != generation {
            return false;
        }
        // A provider can return an empty list without a transport error.
        // Keep the usable list and its age so a later explicit request can retry.
        if !catalog.has_connected_models()
            && cached.get(cache_key).is_some_and(|previous| {
                previous.executable_revision == executable_revision
                    && previous.catalog.has_connected_models()
            })
        {
            return true;
        }
        let changed = cached
            .get(cache_key)
            .is_none_or(|previous| previous.catalog != catalog);
        cached.insert(
            cache_key.to_string(),
            CachedProviderCatalogProjection {
                cached_at: Instant::now(),
                #[cfg(any(test, feature = "test-support"))]
                aged_by: Duration::ZERO,
                generation,
                executable_revision,
                catalog,
                provisional: false,
            },
        );
        drop(cached);
        if changed {
            self.changed();
        }
        true
    }

    /// The kernel's startup warm-up result for a scope. It leaves out what only a
    /// client read may start (an account-free provider's server), so it is kept
    /// as an answer from memory that is never fresh: the first client read serves
    /// it, revalidates in the background, and a change event follows if that read
    /// finds more. A fresher copy, or one offering a provider this one lacks, is never replaced.
    #[cfg(any(test, feature = "test-support"))]
    pub fn update_scoped_provisional_if_generation(
        &self,
        cache_key: &str,
        catalog: OpenCodeProviderCatalog,
        generation: u64,
    ) -> bool {
        self.update_scoped_provisional_for_revision_if_generation(
            cache_key, catalog, generation, None,
        )
    }

    pub fn update_scoped_provisional_for_revision_if_generation(
        &self,
        cache_key: &str,
        catalog: OpenCodeProviderCatalog,
        generation: u64,
        executable_revision: Option<String>,
    ) -> bool {
        let mut cached = self
            .catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.generation.load(std::sync::atomic::Ordering::Acquire) != generation {
            return false;
        }
        // Never replace a copy from the same CLI revision with one that offers less:
        // a client-loaded copy (even a stale one after an account change) may list a
        // provider the warm-up left out, and the warm-up must not take it away.
        if cached.get(cache_key).is_some_and(|previous| {
            let same_revision = previous
                .executable_revision
                .as_deref()
                .is_none_or(|stored| {
                    executable_revision
                        .as_deref()
                        .is_none_or(|current| stored == current)
                });
            same_revision
                && ((previous.catalog.has_connected_models() && !catalog.has_connected_models())
                    || (!previous.provisional && previous.generation == generation)
                    || previous.catalog.all.iter().any(|kept| {
                        !catalog.all.iter().any(|offered| offered.id == kept.id)
                            && (!previous.provisional || !kept.models.is_empty())
                    }))
        }) {
            return true;
        }
        let changed = cached
            .get(cache_key)
            .is_none_or(|previous| previous.catalog != catalog);
        cached.insert(
            cache_key.to_string(),
            CachedProviderCatalogProjection {
                cached_at: Instant::now(),
                #[cfg(any(test, feature = "test-support"))]
                aged_by: Duration::ZERO,
                generation,
                executable_revision,
                catalog,
                provisional: true,
            },
        );
        drop(cached);
        if changed {
            self.changed();
        }
        true
    }

    /// A discovery that an invalidation overtook is still the best known model
    /// metadata for a scope that has none: keep it as stale, never fresh.
    pub fn update_scoped_stale_for_revision_if_absent(
        &self,
        cache_key: &str,
        catalog: OpenCodeProviderCatalog,
        generation: u64,
        executable_revision: Option<String>,
    ) {
        let mut cached = self
            .catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cached.get(cache_key).is_some_and(|previous| {
            previous
                .executable_revision
                .as_deref()
                .is_none_or(|stored| {
                    executable_revision
                        .as_deref()
                        .is_none_or(|current| stored == current)
                })
        }) {
            return;
        }
        cached.insert(
            cache_key.to_string(),
            CachedProviderCatalogProjection {
                cached_at: Instant::now(),
                #[cfg(any(test, feature = "test-support"))]
                aged_by: Duration::ZERO,
                generation,
                executable_revision,
                catalog,
                provisional: false,
            },
        );
        drop(cached);
        self.changed();
    }

    /// Ends the background discovery of `cache_key`, with its failure if it failed. The failure
    /// is kept under the same lock that ends the discovery, so no agent joins in between.
    pub fn finish_refresh(&self, cache_key: &str, generation: u64, failure: Option<String>) {
        let mut running = self
            .refresh_in_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (Some(FailureKept::ForAgentDiscovery), Some(error)) =
            (running.remove(cache_key), failure)
        {
            self.record_load_failure(cache_key, error, generation);
        }
        drop(running);
        #[cfg(any(test, feature = "test-support"))]
        self.refresh_finished.notify_waiters();
        // A change during discovery needs one fresh attempt after this gate
        // opens. Ordinary completion/failure never creates a polling loop.
        if generation != self.invalidation_generation() {
            self.changed();
        }
    }

    pub fn invalidate(&self) {
        // A failure was the old settings' answer; the next discovery decides for the new ones.
        // The generation advances under the failures lock, so a lookup sees either the old
        // settings' failures or none, and a failure recorded for the new generation stays.
        #[cfg(any(test, feature = "test-support"))]
        let mut failures = match self.load_failures.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if let Some(contended) = self
                    .on_invalidate_failures_lock_contended
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    let _ = contended.send(());
                }
                self.load_failures
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            }
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let mut failures = self
            .load_failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        failures.clear();
        drop(failures);
        // MP-08 / MP-10 / MP-11: account metadata is read fresh separately.
        // Keep scoped model metadata for the existing stale-while-refresh path,
        // so changes such as a rename do not block on provider model discovery.
        // The generation fence still rejects fresh reads and older refresh jobs.
        // An account added, removed or signed in or out moves the catalog
        // revision instead (`provider_catalog_revision`), so its stale copy is
        // never served.
        self.changed();
    }

    pub fn health_snapshot(&self, ttl: Duration) -> ProviderCatalogHealthSnapshot {
        let cached = self
            .catalogs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get("")
            .cloned();
        let Some(cached) = cached else {
            return ProviderCatalogHealthSnapshot {
                cached: false,
                expired: false,
                age_ms: None,
                ttl_ms: ttl.as_millis() as u64,
            };
        };
        let age = cached.cached_at.elapsed();
        ProviderCatalogHealthSnapshot {
            cached: true,
            expired: cached.generation != self.invalidation_generation() || age >= ttl,
            age_ms: Some(age.as_millis() as u64),
            ttl_ms: ttl.as_millis() as u64,
        }
    }
}

#[cfg(test)]
mod provider_catalog_projection_tests {
    use super::*;

    fn catalog(provider: &str) -> OpenCodeProviderCatalog {
        OpenCodeProviderCatalog {
            all: vec![crate::provider::OpenCodeProviderInfo {
                id: provider.to_string(),
                name: provider.to_string(),
                remote_machine_aliases: Vec::new(),
                models: Default::default(),
            }],
            default: Default::default(),
            connected: vec![provider.to_string()],
        }
    }

    // Review P2 on #1864 (f0a3140c59f): an agent's discovery joins a client's just before it
    // ends. Joining and ending take one lock, so the failure is kept for the agent.
    #[test]
    fn an_agent_joining_before_a_discovery_ends_keeps_its_failure() {
        let store = ProviderCatalogProjectionStore::default();
        let generation = store.begin_refresh("scope", FailureKept::No).unwrap();
        assert_eq!(
            store.begin_refresh("scope", FailureKept::ForAgentDiscovery),
            None,
            "the agent joins the running discovery"
        );
        store.finish_refresh(
            "scope",
            generation,
            Some("the account needs sign-in".into()),
        );
        assert_eq!(
            store.load_failure("scope").as_deref(),
            Some("the account needs sign-in")
        );
    }

    // Review P2 on #1864 (f0a3140c59f): an agent's interest ends with the discovery it joined; a
    // later client discovery of the scope, for example of a removed account, keeps nothing.
    #[test]
    fn an_agents_interest_ends_with_its_discovery() {
        let store = ProviderCatalogProjectionStore::default();
        let generation = store
            .begin_refresh("scope", FailureKept::ForAgentDiscovery)
            .unwrap();
        store.finish_refresh("scope", generation, None);
        let generation = store.begin_refresh("scope", FailureKept::No).unwrap();
        store.finish_refresh("scope", generation, Some("the account was removed".into()));
        assert_eq!(store.load_failure("scope"), None);
    }

    // Review P2 on #1864: a discovery that fails against settings an account change replaced
    // reports nothing for the new settings, and an account change ends any kept failure.
    #[test]
    fn a_failure_from_replaced_account_settings_is_not_reported() {
        let store = ProviderCatalogProjectionStore::default();
        let before = store.invalidation_generation();
        store.record_load_failure("scope", "the account needs sign-in".into(), before);
        assert_eq!(
            store.load_failure("scope").as_deref(),
            Some("the account needs sign-in")
        );
        store.invalidate();
        assert_eq!(
            store.load_failure("scope"),
            None,
            "the account change ends it"
        );
        store.record_load_failure("scope", "the account needs sign-in".into(), before);
        assert_eq!(
            store.load_failure("scope"),
            None,
            "a load started before the change reports nothing for the new settings"
        );
    }

    // Review P2 on #1864: an account change advances the generation and ends the old failures
    // as one step for anyone reading or recording a failure.
    #[test]
    fn an_account_change_ends_old_failures_in_one_step_with_its_generation() {
        let store = ProviderCatalogProjectionStore::default();
        let before = store.invalidation_generation();
        store.record_load_failure("scope", "the account needs sign-in".into(), before);
        let (contended_tx, contended_rx) = std::sync::mpsc::channel();
        *store.on_invalidate_failures_lock_contended.lock().unwrap() = Some(contended_tx);
        std::thread::scope(|scope| {
            let failures = store.load_failures.lock().unwrap();
            let change = scope.spawn(|| store.invalidate());
            contended_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("invalidate should attempt and block on the failures lock");
            assert_eq!(
                store.invalidation_generation(),
                before,
                "while a failure lookup runs, the change has not advanced the generation"
            );
            drop(failures);
            change.join().unwrap();
        });
        assert_eq!(store.load_failure("scope"), None);
        let after = store.invalidation_generation();
        assert_ne!(after, before);
        store.record_load_failure("scope", "the new account needs sign-in".into(), after);
        assert_eq!(
            store.load_failure("scope").as_deref(),
            Some("the new account needs sign-in")
        );
    }

    #[test]
    fn expired_catalog_remains_available_as_last_known_projection() {
        let store = ProviderCatalogProjectionStore::default();
        store.update(catalog("codex"));

        assert!(store.get_scoped("", Duration::ZERO).is_none());
        assert_eq!(
            store
                .cached()
                .expect("cached catalog should remain")
                .connected,
            vec!["codex"]
        );
    }

    #[test]
    fn mp08_mp10_invalidation_keeps_models_for_immediate_account_revision_reads() {
        let store = ProviderCatalogProjectionStore::default();
        store.update_scoped("owner-a:claude:work:local", catalog("claude"));
        let sequence = store.change_sequence();
        store.invalidate();
        assert!(store.change_sequence() > sequence);
        assert!(
            store
                .get_scoped("owner-a:claude:work:local", Duration::from_secs(3600))
                .is_none(),
            "invalidated models are never fresh"
        );
        assert_eq!(
            store
                .cached_scoped("owner-a:claude:work:local")
                .expect("stale model metadata must not block fresh account labels")
                .connected,
            vec!["claude"]
        );
        assert!(
            store.cached_scoped("owner-b:claude:work:local").is_none(),
            "stale data stays in its owner/profile/location scope"
        );
    }

    #[test]
    fn a_warm_up_copy_answers_from_memory_but_is_never_fresh() {
        let store = ProviderCatalogProjectionStore::default();
        let generation = store.invalidation_generation();

        assert!(store.update_scoped_provisional_if_generation(
            "scope",
            catalog("claude"),
            generation
        ));

        assert!(
            store
                .get_scoped("scope", Duration::from_secs(3600))
                .is_none(),
            "a client read must revalidate the warm-up copy"
        );
        assert_eq!(
            store
                .cached_scoped("scope")
                .expect("the warm-up copy still answers from memory")
                .connected,
            vec!["claude"]
        );
        // The client's own load replaces it with a fresh copy that the warm-up
        // never takes away, even when that copy offers a provider the warm-up lacks.
        assert!(store.update_scoped_if_generation("scope", catalog("opencode"), generation));
        assert!(store
            .get_scoped("scope", Duration::from_secs(3600))
            .is_some());
        assert!(store.update_scoped_provisional_if_generation(
            "scope",
            catalog("claude"),
            generation
        ));
        assert_eq!(
            store.cached_scoped("scope").unwrap().connected,
            vec!["opencode"]
        );
        assert!(store
            .get_scoped("scope", Duration::from_secs(3600))
            .is_some());
    }

    #[test]
    fn a_warm_up_copy_never_replaces_a_stale_copy_that_offers_more() {
        let store = ProviderCatalogProjectionStore::default();
        store.update_scoped("scope", catalog("opencode"));
        store.invalidate();
        let generation = store.invalidation_generation();

        assert!(store.update_scoped_provisional_if_generation(
            "scope",
            catalog("claude"),
            generation
        ));

        assert_eq!(
            store.cached_scoped("scope").unwrap().connected,
            vec!["opencode"],
            "the warm-up left a provider out that the stale copy still lists"
        );
        store.invalidate();
        assert!(
            !store.update_scoped_provisional_if_generation("scope", catalog("claude"), generation),
            "a warm-up an invalidation overtook is dropped"
        );
    }

    #[test]
    fn explicit_invalidation_rejects_an_inflight_refresh() {
        let store = ProviderCatalogProjectionStore::default();
        store.update(catalog("codex"));
        let generation = store
            .begin_refresh("", FailureKept::No)
            .expect("first refresh should acquire the gate");

        store.invalidate();

        assert!(!store.update_scoped_if_generation("", catalog("opencode"), generation));
        assert!(store.get_scoped("", Duration::from_secs(3600)).is_none());
        assert_eq!(
            store
                .cached()
                .expect("only the previous scoped metadata remains")
                .connected,
            vec!["codex"]
        );
        store.finish_refresh("", generation, None);
        assert!(store.begin_refresh("", FailureKept::No).is_some());
    }

    #[test]
    fn mp08_mp10_model_refreshes_are_scoped_and_retry_changes_during_discovery() {
        let store = ProviderCatalogProjectionStore::default();
        let generation = store
            .begin_refresh("owner-a:claude:work:local", FailureKept::No)
            .unwrap();
        assert!(store
            .begin_refresh("owner-a:claude:work:local", FailureKept::No)
            .is_none());
        let other = store
            .begin_refresh("owner-a:claude:personal:local", FailureKept::No)
            .expect("one scope must not suppress another scope's refresh");
        let sequence = store.change_sequence();
        store.finish_refresh("owner-a:claude:personal:local", other, None);
        assert_eq!(
            store.change_sequence(),
            sequence,
            "ordinary completion does not poll"
        );
        store.invalidate();
        let sequence = store.change_sequence();
        store.finish_refresh("owner-a:claude:work:local", generation, None);
        assert!(
            store.change_sequence() > sequence,
            "a newer invalidation is retried after the old job releases its scope"
        );
        assert_eq!(
            store.begin_refresh("owner-a:claude:work:local", FailureKept::No),
            Some(store.invalidation_generation())
        );
    }

    #[test]
    fn catalog_refreshes_coalesce_only_their_own_scope() {
        let store = ProviderCatalogProjectionStore::default();
        let generation = store
            .begin_refresh("owner-a:opencode", FailureKept::No)
            .expect("first refresh of a scope should acquire its gate");
        assert!(store
            .begin_refresh("owner-a:opencode", FailureKept::No)
            .is_none());
        assert!(store
            .begin_refresh("owner-b:claude", FailureKept::No)
            .is_some());
        store.finish_refresh("owner-a:opencode", generation, None);
        assert!(store
            .begin_refresh("owner-b:claude", FailureKept::No)
            .is_none());
        assert!(store
            .begin_refresh("owner-a:opencode", FailureKept::No)
            .is_some());
    }

    #[test]
    fn catalogs_are_isolated_by_owner_profile_and_execution_location_key() {
        let store = ProviderCatalogProjectionStore::default();
        store.update_scoped("owner-a:codex:work:local", catalog("codex-work"));
        store.update_scoped("owner-a:codex:personal:slice-a", catalog("codex-personal"));
        store.update_scoped("owner-b:codex:work:local", catalog("codex-owner-b"));

        assert_eq!(
            store
                .cached_scoped("owner-a:codex:work:local")
                .expect("work catalog")
                .connected,
            vec!["codex-work"]
        );
        assert_eq!(
            store
                .cached_scoped("owner-a:codex:personal:slice-a")
                .expect("personal slice catalog")
                .connected,
            vec!["codex-personal"]
        );
        assert_eq!(
            store
                .cached_scoped("owner-b:codex:work:local")
                .expect("other owner catalog")
                .connected,
            vec!["codex-owner-b"]
        );
    }

    #[test]
    fn executable_revision_change_invalidates_fresh_and_stale_cached_catalogs() {
        let store = ProviderCatalogProjectionStore::default();
        let generation = store.invalidation_generation();
        assert!(store.update_scoped_for_revision_if_generation(
            "owner:codex",
            catalog("codex"),
            generation,
            Some("rev-0.170".into()),
        ));

        assert!(store
            .get_scoped_for_revision("owner:codex", Duration::from_secs(3600), "rev-0.170")
            .is_some());
        assert!(store
            .cached_scoped_for_revision("owner:codex", "rev-0.170")
            .is_some());

        // When the CLI executable revision changes on disk, neither fresh nor stale
        // reads may serve the superseded binary's model list.
        assert!(store
            .get_scoped_for_revision("owner:codex", Duration::from_secs(3600), "rev-0.177.3")
            .is_none());
        assert!(store
            .cached_scoped_for_revision("owner:codex", "rev-0.177.3")
            .is_none());
    }
}

#[cfg(test)]
mod client_catalog_change_tests {
    use super::*;
    #[tokio::test]
    async fn mp08_mp10_catalog_changes_wake_without_polling_and_ignore_identical_refreshes() {
        let store = ProviderCatalogProjectionStore::default();
        let sequence = store.change_sequence();
        let changed = store.wait_for_change_after(sequence);
        store.invalidate();
        tokio::time::timeout(Duration::from_millis(50), changed)
            .await
            .expect("invalidation wakes even without a warmed catalog");
        let catalog = OpenCodeProviderCatalog {
            all: vec![],
            default: Default::default(),
            connected: vec![],
        };
        store.update_scoped("owner", catalog.clone());
        let sequence = store.change_sequence();
        store.update_scoped("owner", catalog);
        assert_eq!(
            store.change_sequence(),
            sequence,
            "an unchanged refresh must not create an event/fetch loop"
        );
        assert!(tokio::time::timeout(
            Duration::from_millis(10),
            store.wait_for_change_after(sequence)
        )
        .await
        .is_err());
    }
}
