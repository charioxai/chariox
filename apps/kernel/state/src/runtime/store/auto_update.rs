// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Automatic Store App updates (Row 2350).
//!
//! Piggybacks on the kernel's existing periodic release check (no new polling loop) and
//! updates eligible Store/built-in Release-channel Apps one after the other without prompts:
//! - Same publisher and already-trusted signature as the installed App, Release channel only;
//!   file-installed (`LocalFile`) and dev (`Dev`) Apps are left alone; never downgrades.
//! - Defers while an App is in use (open view at any client, running/queued call, agent
//!   working with it, active delivery, pending lifecycle, or due/unacked events/wakes/schedules),
//!   then updates on last view close or the next idle wake-pump pass.
//! - Always-in-use ceiling: after `ALWAYS_IN_USE_MAX_DEFER` (24h) with no active calls,
//!   deliveries, or waiting work, triggers the kernel's existing draft-preserving view handoff
//!   (`ClientAppViewHandoffCoordinator`). If a view cannot quiesce, the handoff aborts cleanly
//!   and the old version keeps running.
//! - Records failures per check epoch so failed updates are not retried until the next
//!   scheduled check or an explicit manual retry button press.

use std::cmp::Ordering as CmpOrdering;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use chariox_app_package::TrustedPublisher;
use chariox_app_runtime::installation::channel::AcquisitionSource;
use sha2::{Digest, Sha256};

use super::{
    load_installed_map, resolve_package_url, resolve_verified_catalog, InstalledAppInfo,
    StoreInstall,
};
use crate::config::DaemonConfig;
use crate::durable_state::app_installation_operations::InstallPhase;
use crate::error::DaemonError;
use crate::runtime::state::KernelRuntimeState;

/// Minimum interval between automatic Store catalog checks (matches `SCHEDULED_MIN_AGE`).
const AUTO_CHECK_MIN_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Maximum time a deferred update waits when an App's window stays open continuously.
/// Once elapsed and no active calls, deliveries, or waiting work are in flight, the kernel
/// triggers a draft-preserving handoff (`ClientAppViewHandoffCoordinator`).
pub const ALWAYS_IN_USE_MAX_DEFER: Duration = Duration::from_secs(24 * 60 * 60);
/// Upper bound to wait for one sequential `BeginAppUpdate` operation to reach a terminal phase.
const SEQUENTIAL_SETTLE_LIMIT: Duration = Duration::from_secs(120);
const SEQUENTIAL_SETTLE_POLL: Duration = Duration::from_millis(25);

const AUTO_UPDATE_REQUEST_PREFIX: &str = "store-auto-update-";
const CONTRACT_UPDATE_REQUEST_PREFIX: &str = "store-contract-update-";

pub(crate) fn is_auto_update_request_id(request_id: &str) -> bool {
    request_id.starts_with(AUTO_UPDATE_REQUEST_PREFIX)
        || request_id.starts_with(CONTRACT_UPDATE_REQUEST_PREFIX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<&'a str>,
}

fn parse_semver_numeric(part: &str) -> Option<u64> {
    if part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
        return None;
    }
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

fn parse_semver(raw: &str) -> Option<SemVer<'_>> {
    let without_build = raw.split('+').next()?;
    let (core, pre_str) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_semver_numeric(parts.next()?)?;
    let minor = parse_semver_numeric(parts.next()?)?;
    let patch = parse_semver_numeric(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre_str {
        Some(pre) => {
            if pre.is_empty() {
                return None;
            }
            let mut idents = Vec::new();
            for ident in pre.split('.') {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
                if ident.bytes().all(|b| b.is_ascii_digit())
                    && ident.len() > 1
                    && ident.starts_with('0')
                {
                    return None;
                }
                idents.push(ident);
            }
            idents
        }
        None => Vec::new(),
    };
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn cmp_semver(a: &SemVer<'_>, b: &SemVer<'_>) -> CmpOrdering {
    (a.major, a.minor, a.patch)
        .cmp(&(b.major, b.minor, b.patch))
        .then_with(|| match (a.pre.is_empty(), b.pre.is_empty()) {
            (true, true) => CmpOrdering::Equal,
            (true, false) => CmpOrdering::Greater,
            (false, true) => CmpOrdering::Less,
            (false, false) => {
                for (left, right) in a.pre.iter().zip(b.pre.iter()) {
                    let ord = match (left.parse::<u64>(), right.parse::<u64>()) {
                        (Ok(l), Ok(r)) => l.cmp(&r),
                        (Ok(_), Err(_)) => CmpOrdering::Less,
                        (Err(_), Ok(_)) => CmpOrdering::Greater,
                        (Err(_), Err(_)) => left.cmp(right),
                    };
                    if ord != CmpOrdering::Equal {
                        return ord;
                    }
                }
                a.pre.len().cmp(&b.pre.len())
            }
        })
}

/// Strict SemVer 2.0.0 upgrade check: returns `true` only when both versions are valid SemVer
/// and `candidate` is strictly newer than `current` (never downgrades or re-installs equal).
pub(crate) fn is_newer_semver(candidate: &str, current: &str) -> bool {
    let (Some(cand), Some(curr)) = (parse_semver(candidate), parse_semver(current)) else {
        return false;
    };
    cmp_semver(&cand, &curr) == CmpOrdering::Greater
}

#[derive(Clone)]
struct PendingStoreUpdate {
    app_id: String,
    installation_id: String,
    generation: u64,
    target_version: String,
    package_url: String,
    package_sha256: String,
    package_bytes: u64,
    verified_key: TrustedPublisher,
    check_epoch: u64,
    needs_contract_update: bool,
}

#[derive(Clone)]
struct DeferredEntry {
    update: PendingStoreUpdate,
    first_deferred_at: Instant,
}

#[derive(Clone, PartialEq, Eq)]
struct FailedAttempt {
    generation: u64,
    package_sha256: String,
    check_epoch: u64,
}

struct AutoUpdateState {
    boot_nonce: u64,
    check_epoch: u64,
    last_auto_check: Option<Instant>,
    deferred: BTreeMap<(String, String), DeferredEntry>,
    failed: BTreeMap<(String, String), FailedAttempt>,
    max_defer: Duration,
}

impl Default for AutoUpdateState {
    fn default() -> Self {
        Self {
            boot_nonce: rand::random(),
            check_epoch: 0,
            last_auto_check: None,
            deferred: BTreeMap::new(),
            failed: BTreeMap::new(),
            max_defer: ALWAYS_IN_USE_MAX_DEFER,
        }
    }
}

/// Per-kernel state for automatic Store App updates: tracks deferred updates waiting for an
/// App to become idle, per-epoch failure cooldowns, single-flight catalog checks, and sequential
/// update execution.
#[derive(Clone, Default)]
pub struct DeferredStoreUpdates {
    checking: Arc<AtomicBool>,
    applying: Arc<tokio::sync::Mutex<()>>,
    state: Arc<Mutex<AutoUpdateState>>,
}

struct CheckGuard(Arc<AtomicBool>);
impl Drop for CheckGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl DeferredStoreUpdates {
    fn lock(&self) -> std::sync::MutexGuard<'_, AutoUpdateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn try_begin_check(&self, force_check: bool) -> Option<CheckGuard> {
        if self
            .checking
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        let guard = CheckGuard(Arc::clone(&self.checking));
        if !force_check {
            let state = self.lock();
            if state
                .last_auto_check
                .is_some_and(|at| at.elapsed() < AUTO_CHECK_MIN_INTERVAL)
            {
                return None;
            }
        }
        Some(guard)
    }

    fn record_check_completed(&self) -> u64 {
        let mut state = self.lock();
        state.last_auto_check = Some(Instant::now());
        state.check_epoch = state.check_epoch.saturating_add(1);
        state.check_epoch
    }

    /// True when `(owner, installation_id)` has a deferred Store update waiting for idle/close.
    pub fn has_pending(&self, owner: &str, installation_id: &str) -> bool {
        self.lock()
            .deferred
            .contains_key(&(owner.to_owned(), installation_id.to_owned()))
    }

    /// True when `owner` has any deferred Store update waiting.
    pub fn has_any_pending(&self, owner: &str) -> bool {
        self.lock()
            .deferred
            .keys()
            .any(|(entry_owner, _)| entry_owner == owner)
    }

    /// Clears deferred and failed cooldown entries when the user/agent explicitly retries or
    /// installs the App manually.
    pub fn clear_app(&self, owner: &str, installation_id: &str) {
        let mut state = self.lock();
        let key = (owner.to_owned(), installation_id.to_owned());
        state.deferred.remove(&key);
        state.failed.remove(&key);
    }

    fn defer(&self, owner: &str, update: PendingStoreUpdate) {
        let mut state = self.lock();
        let key = (owner.to_owned(), update.installation_id.clone());
        let first_deferred_at = state
            .deferred
            .get(&key)
            .filter(|existing| existing.update.package_sha256 == update.package_sha256)
            .map_or_else(Instant::now, |existing| existing.first_deferred_at);
        state.deferred.insert(
            key,
            DeferredEntry {
                update,
                first_deferred_at,
            },
        );
    }

    fn mark_failed(&self, owner: &str, update: &PendingStoreUpdate) {
        let mut state = self.lock();
        let key = (owner.to_owned(), update.installation_id.clone());
        state.deferred.remove(&key);
        state.failed.insert(
            key,
            FailedAttempt {
                generation: update.generation,
                package_sha256: update.package_sha256.clone(),
                check_epoch: update.check_epoch,
            },
        );
    }

    fn was_failed_in_epoch(
        &self,
        owner: &str,
        installation_id: &str,
        generation: u64,
        package_sha256: &str,
        check_epoch: u64,
    ) -> bool {
        self.lock()
            .failed
            .get(&(owner.to_owned(), installation_id.to_owned()))
            .is_some_and(|prior| {
                prior.generation == generation
                    && prior.package_sha256 == package_sha256
                    && prior.check_epoch == check_epoch
            })
    }

    fn snapshot_deferred(
        &self,
        owner: &str,
        only_installation: Option<&str>,
    ) -> (Vec<DeferredEntry>, Duration) {
        let state = self.lock();
        let entries = state
            .deferred
            .iter()
            .filter(|((entry_owner, inst), _)| {
                entry_owner == owner && only_installation.is_none_or(|only| only == inst)
            })
            .map(|(_, entry)| entry.clone())
            .collect();
        (entries, state.max_defer)
    }

    fn boot_nonce(&self) -> u64 {
        self.lock().boot_nonce
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn backdate_deferred_for_test(&self, owner: &str, installation_id: &str, age: Duration) {
        if let Some(entry) = self
            .lock()
            .deferred
            .get_mut(&(owner.to_owned(), installation_id.to_owned()))
        {
            if let Some(earlier) = Instant::now().checked_sub(age) {
                entry.first_deferred_at = earlier;
            }
        }
    }
}

fn auto_update_epoch_request_id(
    installation_id: &str,
    generation: u64,
    package_digest: &str,
    boot_nonce: u64,
    check_epoch: u64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(installation_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(generation.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(package_digest.as_bytes());
    hasher.update(b"\0");
    hasher.update(boot_nonce.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(check_epoch.to_string().as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("{AUTO_UPDATE_REQUEST_PREFIX}{}", &digest[..32])
}

/// True while the App has active runtime work: a running/queued call (from a person, view, or
/// agent), an active event/wake delivery, a lifecycle transition, or due/unacked events, wakes,
/// or schedules waiting for it.
pub(crate) async fn is_app_actively_busy(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
    now_ms: u64,
) -> bool {
    let control = runtime.app_control();
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    {
        if control
            .active_app_lease(owner, installation_id)
            .is_some_and(|lease| lease.has_active_calls() || lease.is_delivering())
        {
            return true;
        }
        if control
            .lifecycle()
            .has_pending_owner(owner, installation_id)
        {
            return true;
        }
    }
    let store = runtime.durable_state_store().clone();
    let control = control.clone();
    let owner_owned = owner.to_owned();
    let inst_owned = installation_id.to_owned();
    tokio::task::spawn_blocking(move || {
        if store.has_deliverable_app_events(&owner_owned, &inst_owned) {
            return true;
        }
        if store.has_due_app_wakes(&owner_owned, &inst_owned, now_ms) {
            return true;
        }
        if let Some(scheduled) = control.scheduled_events_if_present() {
            if scheduled
                .has_due_or_pending_work(&owner_owned, &inst_owned, now_ms as i64)
                .unwrap_or(false)
            {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(true)
}

/// Condition 1: an App is in use when any client (desktop, phone, browser, CLI, or Room view)
/// has a window open for it, OR it has active/waiting runtime work (`is_app_actively_busy`).
pub(crate) async fn is_app_in_use(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
    now_ms: u64,
) -> bool {
    if runtime
        .app_control()
        .has_visible_app_view(owner, installation_id)
    {
        return true;
    }
    is_app_actively_busy(runtime, owner, installation_id, now_ms).await
}

/// Checks the configured Store for newer releases of Store/built-in Release-channel Apps and
/// applies them sequentially when idle (or defers while in use).
///
/// Called from the existing periodic release check (`provider_updates.rs`) and on Cloud relay
/// connect. Makes zero network calls when no eligible Release Apps are installed or when an
/// automatic check already ran within `AUTO_CHECK_MIN_INTERVAL` (unless `force_check` is true).
pub async fn auto_update_store_apps(
    config: &DaemonConfig,
    runtime: &KernelRuntimeState,
    owner: &str,
    force_check: bool,
) {
    if runtime.is_shutting_down() {
        return;
    }
    let deferred = runtime.app_control().deferred_store_updates().clone();
    let Some(_check_guard) = deferred.try_begin_check(force_check) else {
        return;
    };

    let Ok(installed) = load_installed_map(runtime, owner).await else {
        return;
    };
    if installed.is_empty() {
        return;
    }

    let check_store = runtime.durable_state_store().clone();
    let check_owner = owner.to_owned();
    let eligible: Vec<(String, InstalledAppInfo, bool)> = tokio::task::spawn_blocking(move || {
        installed
            .into_iter()
            .filter_map(|(app_id, info)| {
                if info.pending_update {
                    return None;
                }
                let source = check_store
                    .latest_committed_app_install_source(&check_owner, &info.installation_id);
                // Condition 2: leave file-installed and dev/unknown Apps alone; only Store and
                // built-in Release-channel installations auto-update from the Store.
                if source != Some(AcquisitionSource::Library) {
                    return None;
                }
                let needs_contract_update =
                    check_store.active_app_needs_update(&check_owner, &info.installation_id);
                Some((app_id, info, needs_contract_update))
            })
            .collect()
    })
    .await
    .unwrap_or_default();

    if eligible.is_empty() {
        return;
    }

    let (store_url, catalog, verified_key) = match resolve_verified_catalog(config).await {
        Ok(Some(fetched)) => fetched,
        Ok(None) => return,
        Err(error) => {
            crate::logging::warn_with_fields(
                "app.store.auto_update",
                "Skipping automatic Store update check",
                serde_json::json!({ "owner": owner, "error": error.to_string() }),
            );
            return;
        }
    };
    let check_epoch = deferred.record_check_completed();

    let mut ready_now = Vec::new();
    for (app_id, info, needs_contract_update) in eligible {
        if runtime.is_shutting_down() {
            return;
        }
        let Some(entry) = catalog.apps.iter().find(|entry| {
            entry.app_id == app_id
                && entry.package_sha256 != info.package_digest
                && entry.min_kernel_protocol <= crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
                // Condition 2: same publisher & verified signature key, strict SemVer upgrade only.
                && entry.publisher.id == info.publisher_id
                && verified_key.publisher_id == info.publisher_id
                && verified_key.key_id == entry.publisher.key_id
                && is_newer_semver(&entry.version, &info.version)
        }) else {
            continue;
        };

        // Condition 2: publisher key must already be trusted (and not revoked) on this machine.
        let trust_store = runtime.durable_state_store().clone();
        let trust_owner = owner.to_owned();
        let trust_pub = info.publisher_id.clone();
        let trust_key = verified_key.key_id.clone();
        let trusted = tokio::task::spawn_blocking(move || {
            trust_store
                .trusted_app_publisher(&trust_owner, &trust_pub, &trust_key)
                .is_ok()
        })
        .await
        .unwrap_or(false);
        if !trusted {
            continue;
        }

        if deferred.was_failed_in_epoch(
            owner,
            &info.installation_id,
            info.generation,
            &entry.package_sha256,
            check_epoch,
        ) {
            continue;
        }

        let package_url = match resolve_package_url(&store_url, &entry.package_url) {
            Ok(url) => url,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "app.store.auto_update",
                    "Skipping App auto-update due to invalid package URL",
                    serde_json::json!({ "owner": owner, "app_id": app_id, "error": error.to_string() }),
                );
                continue;
            }
        };

        let pending = PendingStoreUpdate {
            app_id,
            installation_id: info.installation_id.clone(),
            generation: info.generation,
            target_version: entry.version.clone(),
            package_url,
            package_sha256: entry.package_sha256.clone(),
            package_bytes: entry.package_bytes,
            verified_key: verified_key.clone(),
            check_epoch,
            needs_contract_update,
        };

        let now_ms = crate::session::unix_epoch_ms();
        if !needs_contract_update
            && is_app_in_use(runtime, owner, &info.installation_id, now_ms).await
        {
            deferred.defer(owner, pending.clone());
            let (snapshot, max_defer) =
                deferred.snapshot_deferred(owner, Some(&info.installation_id));
            let past_ceiling = snapshot
                .first()
                .is_some_and(|item| item.first_deferred_at.elapsed() >= max_defer);
            if !past_ceiling
                || is_app_actively_busy(runtime, owner, &info.installation_id, now_ms).await
            {
                continue;
            }
        }
        ready_now.push(pending);
    }

    // Condition 4: apply eligible updates strictly one after the other.
    for pending in ready_now {
        if runtime.is_shutting_down() {
            return;
        }
        apply_single_store_update(runtime, owner, pending).await;
    }
}

/// Applies deferred Store updates for `owner` once each App is idle (or past the always-in-use
/// ceiling with no active calls/deliveries/waiting work). Makes zero catalog HTTP calls.
pub async fn apply_deferred_store_updates(
    runtime: &KernelRuntimeState,
    owner: &str,
    only_installation: Option<&str>,
) {
    if runtime.is_shutting_down() {
        return;
    }
    let deferred = runtime.app_control().deferred_store_updates().clone();
    let has_any = match only_installation {
        Some(inst) => deferred.has_pending(owner, inst),
        None => deferred.has_any_pending(owner),
    };
    if !has_any {
        return;
    }
    let (entries, max_defer) = deferred.snapshot_deferred(owner, only_installation);
    for entry in entries {
        if runtime.is_shutting_down() {
            return;
        }
        let now_ms = crate::session::unix_epoch_ms();
        let inst = &entry.update.installation_id;
        if is_app_in_use(runtime, owner, inst, now_ms).await {
            let past_ceiling = entry.first_deferred_at.elapsed() >= max_defer;
            if !past_ceiling || is_app_actively_busy(runtime, owner, inst, now_ms).await {
                continue;
            }
        }
        apply_single_store_update(runtime, owner, entry.update).await;
    }
}

async fn apply_single_store_update(
    runtime: &KernelRuntimeState,
    owner: &str,
    pending: PendingStoreUpdate,
) {
    let deferred = runtime.app_control().deferred_store_updates().clone();
    let _apply_guard = deferred.applying.lock().await;

    // Re-read current installation state under the sequential apply lock so we never act on a
    // stale generation or an App that was manually updated, uninstalled, or became busy.
    let Ok(installed) = load_installed_map(runtime, owner).await else {
        return;
    };
    let Some(current) = installed
        .get(&pending.app_id)
        .filter(|info| info.installation_id == pending.installation_id)
        .cloned()
    else {
        deferred.clear_app(owner, &pending.installation_id);
        return;
    };
    if current.pending_update
        || current.package_digest == pending.package_sha256
        || !is_newer_semver(&pending.target_version, &current.version)
        || current.publisher_id != pending.verified_key.publisher_id
    {
        deferred.clear_app(owner, &pending.installation_id);
        return;
    }

    let now_ms = crate::session::unix_epoch_ms();
    if !pending.needs_contract_update
        && is_app_in_use(runtime, owner, &current.installation_id, now_ms).await
    {
        let (snapshot, max_defer) =
            deferred.snapshot_deferred(owner, Some(&current.installation_id));
        let past_ceiling = snapshot
            .first()
            .is_some_and(|item| item.first_deferred_at.elapsed() >= max_defer);
        if !past_ceiling
            || is_app_actively_busy(runtime, owner, &current.installation_id, now_ms).await
        {
            deferred.defer(owner, pending);
            return;
        }
    }

    let request_id = auto_update_epoch_request_id(
        &current.installation_id,
        current.generation,
        &pending.package_sha256,
        deferred.boot_nonce(),
        pending.check_epoch,
    );
    let lookup_store = runtime.durable_state_store().clone();
    let lookup_owner = owner.to_owned();
    let lookup_req_id = request_id.clone();
    let already_started = tokio::task::spawn_blocking(move || {
        lookup_store
            .first_app_install_status(&lookup_owner, &lookup_req_id)
            .is_ok()
    })
    .await
    .unwrap_or(false);
    if already_started {
        deferred.mark_failed(owner, &pending);
        return;
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    let was_running = runtime
        .app_control()
        .active_app_lease(owner, &current.installation_id)
        .is_some();

    let install = StoreInstall {
        owner: owner.to_owned(),
        package_url: pending.package_url.clone(),
        package_sha256: pending.package_sha256.clone(),
        package_bytes: pending.package_bytes,
        verified_key: pending.verified_key.clone(),
        existing: Some(current),
        request_id: request_id.clone(),
        target_session: String::new(),
        owner_turn_consent: None,
        enroll_publisher: false,
    };
    let run = runtime.app_control().store_installs().begin(
        owner,
        &pending.app_id,
        &pending.target_version,
        &request_id,
    );
    match install.run(runtime, &run).await {
        Ok(_) => {
            run.handed_over();
            let phase = await_update_terminal(runtime, owner, &request_id).await;
            // Synchronize StoreInstalls immediately so agents and Settings > Apps read the
            // terminal outcome right away.
            let sync_store = runtime.durable_state_store().clone();
            let sync_installs = runtime.app_control().store_installs().clone();
            let sync_owner = owner.to_owned();
            let _ =
                tokio::task::spawn_blocking(move || sync_installs.read(&sync_store, &sync_owner))
                    .await;
            match phase {
                Some(InstallPhase::Committed) => {
                    deferred.clear_app(owner, &pending.installation_id);
                }
                _ => {
                    deferred.mark_failed(owner, &pending);
                    // Condition 5: if a failed update drained a running worker before rolling back
                    // (for example a failing migration), restore the old active worker so it goes
                    // on running with its rolled-back data immediately.
                    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                    if was_running
                        && runtime
                            .app_control()
                            .active_app_lease(owner, &pending.installation_id)
                            .is_none()
                    {
                        let lifecycle = runtime.app_control().lifecycle().clone();
                        let restart_owner = owner.to_owned();
                        let restart_inst = pending.installation_id.clone();
                        let handle = tokio::runtime::Handle::current();
                        let _ = tokio::task::spawn_blocking(move || {
                            lifecycle.start_on_demand_blocking(
                                &restart_owner,
                                &restart_inst,
                                handle,
                            )
                        })
                        .await;
                    }
                }
            }
        }
        Err(DaemonError::LocalTransport { operation, message }) => {
            run.failed(operation);
            deferred.mark_failed(owner, &pending);
            crate::logging::warn_with_fields(
                "app.store.auto_update",
                "Automatic Store update failed",
                serde_json::json!({
                    "owner": owner,
                    "app_id": pending.app_id,
                    "code": operation,
                    "error": message,
                }),
            );
        }
        Err(error) => {
            run.failed("store_install_failed");
            deferred.mark_failed(owner, &pending);
            crate::logging::warn_with_fields(
                "app.store.auto_update",
                "Automatic Store update failed",
                serde_json::json!({
                    "owner": owner,
                    "app_id": pending.app_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

async fn await_update_terminal(
    runtime: &KernelRuntimeState,
    owner: &str,
    request_id: &str,
) -> Option<InstallPhase> {
    let deadline = Instant::now() + SEQUENTIAL_SETTLE_LIMIT;
    loop {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        runtime.app_control().installs().pump(runtime).await;

        let store = runtime.durable_state_store().clone();
        let owner_owned = owner.to_owned();
        let req_owned = request_id.to_owned();
        let phase = tokio::task::spawn_blocking(move || {
            store
                .first_app_install_status(&owner_owned, &req_owned)
                .ok()
                .map(|op| op.phase)
        })
        .await
        .ok()
        .flatten();
        match phase {
            Some(
                terminal @ (InstallPhase::Committed
                | InstallPhase::Failed
                | InstallPhase::Cancelled),
            ) => return Some(terminal),
            None => return None,
            Some(_) => {}
        }
        if runtime.is_shutting_down() || Instant::now() >= deadline {
            return phase;
        }
        tokio::time::sleep(SEQUENTIAL_SETTLE_POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_upgrades_only_and_never_downgrades() {
        assert!(is_newer_semver("1.0.1", "1.0.0"));
        assert!(is_newer_semver("1.1.0", "1.0.9"));
        assert!(is_newer_semver("2.0.0", "1.99.99"));
        assert!(is_newer_semver("1.0.0", "1.0.0-rc.1"));
        assert!(is_newer_semver("1.0.0-rc.2", "1.0.0-rc.1"));
        assert!(is_newer_semver("1.0.0-rc.10", "1.0.0-rc.2"));
        assert!(is_newer_semver("1.0.0-beta.1", "1.0.0-alpha.9"));
        assert!(is_newer_semver("1.0.0-1.a", "1.0.0-1"));

        // Equal (including differing build metadata) -> false.
        assert!(!is_newer_semver("1.0.0", "1.0.0"));
        assert!(!is_newer_semver("1.0.0+build.2", "1.0.0+build.1"));
        assert!(!is_newer_semver("1.0.0-rc.1+abc", "1.0.0-rc.1+def"));

        // Downgrades -> false.
        assert!(!is_newer_semver("1.0.0", "1.0.1"));
        assert!(!is_newer_semver("0.9.9", "1.0.0"));
        assert!(!is_newer_semver("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer_semver("1.0.0-rc.2", "1.0.0-rc.10"));

        // Invalid versions -> fail closed (false).
        assert!(!is_newer_semver("1.0", "1.0.0"));
        assert!(!is_newer_semver("01.0.0", "1.0.0"));
        assert!(!is_newer_semver("1.0.0-", "1.0.0"));
        assert!(!is_newer_semver("v2.0.0", "1.0.0"));
        assert!(!is_newer_semver("2.0.0", "not-semver"));
    }
}
