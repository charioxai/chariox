// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Automatic Store App updates (Row 2350).
//!
//! Piggybacks on the kernel's existing periodic release check (no new polling loop) and
//! updates eligible Store/built-in Release-channel Apps one after the other:
//! - An update with the same or fewer rights installs by itself. One that adds rights asks the
//!   owner once per version (`AuthoritySet`, the one approval rule); the installed version and its
//!   rights go on meanwhile, and other Apps go on updating.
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
    load_installed_map, resolve_package_url, resolve_verified_catalog, store_error,
    InstalledAppInfo, StoreInstall,
};
use crate::config::DaemonConfig;
use crate::durable_state::app_installation_operations::{
    AppUpdateQuestion, InstallConsent, InstallOperation, InstallPhase,
};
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
/// Upper bound without progress before a still-non-terminal automatic update is cancelled
/// through the kernel's normal cancel + cleanup path so the old version keeps running and
/// later automatic updates can proceed.
const STALLED_AUTO_UPDATE_LIMIT: Duration = Duration::from_secs(10 * 60);
const SEQUENTIAL_SETTLE_POLL: Duration = Duration::from_millis(25);

const AUTO_UPDATE_REQUEST_PREFIX: &str = "store-auto-update-";
const CONTRACT_UPDATE_REQUEST_PREFIX: &str = "store-contract-update-";
const AUTO_UPDATE_DEFERRED_CODE: &str = "auto_update_deferred";
const AUTO_UPDATE_STALE_CODE: &str = "auto_update_stale";

/// Whether the kernel itself began the update with this id: a Store check, a retry after one failed,
/// or a new release of a built-in App.
pub(crate) fn is_auto_update_request_id(request_id: &str) -> bool {
    request_id.starts_with(AUTO_UPDATE_REQUEST_PREFIX)
        || request_id.starts_with(CONTRACT_UPDATE_REQUEST_PREFIX)
        || request_id.starts_with(crate::runtime::builtin_apps::BUILTIN_REQUEST_PREFIX)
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

/// Questions about updates the owner was asked: whether this version was one of them, open or
/// answered "Not now". It is never asked a second time.
pub(super) fn already_asked(
    questions: &[AppUpdateQuestion],
    installation_id: &str,
    package_digest: &str,
) -> bool {
    questions.iter().any(|question| {
        question.installation_id == installation_id && question.package_digest == package_digest
    })
}

/// Whether what is staged for this installation is a question the owner has not answered. A newer
/// version may replace it; any other staged update runs to its end first.
pub(super) fn waits_for_owner(questions: &[AppUpdateQuestion], installation_id: &str) -> bool {
    questions
        .iter()
        .any(|question| question.open && question.installation_id == installation_id)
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
pub(super) struct PendingStoreUpdate {
    app_id: String,
    installation_id: String,
    generation: u64,
    target_version: String,
    package_url: String,
    package_sha256: String,
    package_bytes: u64,
    verified_key: TrustedPublisher,
    check_epoch: u64,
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

#[derive(Clone)]
struct InFlightAutoUpdate {
    update: PendingStoreUpdate,
    request_id: String,
    was_running: bool,
    last_progress_phase: Option<InstallPhase>,
    last_progress_attempt: Option<String>,
    last_progress_at: Instant,
}

enum SettleOutcome {
    Committed,
    /// The update adds rights: the owner has the question, and other Apps go on.
    OwnerAsked,
    TerminalFailed,
    StillPending,
}

enum CandidateValidity {
    Valid {
        current: InstalledAppInfo,
        needs_contract_update: bool,
    },
    Stale,
    ReadFailed,
}

/// Whether an automatic update that has not begun ended because the App no longer needs it or the
/// kernel stops: neither is a failure.
pub(super) fn was_overtaken(code: &str) -> bool {
    code == AUTO_UPDATE_STALE_CODE || code == AUTO_UPDATE_DEFERRED_CODE
}

/// What an automatic update looks at once more right before it begins.
pub(super) enum AutoUpdateBeginGate {
    /// The regular Store check.
    Store {
        owner: String,
        pending: Box<PendingStoreUpdate>,
        deferred: DeferredStoreUpdates,
    },
    /// The check for Apps this kernel can no longer run.
    Contract {
        owner: String,
        installation_id: String,
        generation: u64,
        package_sha256: String,
    },
}

impl AutoUpdateBeginGate {
    pub(super) async fn check(&self, runtime: &KernelRuntimeState) -> Result<(), DaemonError> {
        if runtime.is_shutting_down() {
            return Err(store_error(
                AUTO_UPDATE_DEFERRED_CODE,
                "kernel is shutting down",
            ));
        }
        let (owner, pending, deferred) = match self {
            Self::Store {
                owner,
                pending,
                deferred,
            } => (owner, pending, deferred),
            Self::Contract {
                owner,
                installation_id,
                generation,
                package_sha256,
            } => {
                return if still_cannot_run(
                    runtime,
                    owner,
                    installation_id,
                    *generation,
                    package_sha256,
                )
                .await
                {
                    Ok(())
                } else {
                    Err(store_error(
                        AUTO_UPDATE_STALE_CODE,
                        "App changed while update was being prepared",
                    ))
                };
            }
        };
        if deferred.has_any_in_flight(owner) {
            return Err(store_error(
                AUTO_UPDATE_DEFERRED_CODE,
                "Another automatic App update is still settling",
            ));
        }
        match revalidate_candidate(runtime, owner, pending).await {
            CandidateValidity::Stale => Err(store_error(
                AUTO_UPDATE_STALE_CODE,
                "App changed while update was being prepared",
            )),
            CandidateValidity::ReadFailed => Err(store_error(
                AUTO_UPDATE_DEFERRED_CODE,
                "Could not verify App state before beginning update",
            )),
            CandidateValidity::Valid {
                needs_contract_update,
                ..
            } => {
                if should_defer_now(
                    runtime,
                    owner,
                    &pending.installation_id,
                    needs_contract_update,
                    deferred,
                )
                .await
                {
                    return Err(store_error(
                        AUTO_UPDATE_DEFERRED_CODE,
                        "App became busy before update started",
                    ));
                }
                Ok(())
            }
        }
    }
}

struct AutoUpdateState {
    boot_nonce: u64,
    check_epoch: u64,
    last_auto_check: Option<Instant>,
    deferred: BTreeMap<(String, String), DeferredEntry>,
    in_flight: BTreeMap<(String, String), InFlightAutoUpdate>,
    failed: BTreeMap<(String, String), FailedAttempt>,
    max_defer: Duration,
    settle_limit: Duration,
    stalled_cancel_after: Duration,
}

impl Default for AutoUpdateState {
    fn default() -> Self {
        Self {
            boot_nonce: rand::random(),
            check_epoch: 0,
            last_auto_check: None,
            deferred: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            failed: BTreeMap::new(),
            max_defer: ALWAYS_IN_USE_MAX_DEFER,
            settle_limit: SEQUENTIAL_SETTLE_LIMIT,
            stalled_cancel_after: STALLED_AUTO_UPDATE_LIMIT,
        }
    }
}

/// Per-kernel state for automatic Store App updates: tracks deferred updates waiting for an
/// App to become idle, per-epoch failure cooldowns, single-flight catalog checks, and sequential
/// update execution.
#[derive(Clone, Default)]
pub struct DeferredStoreUpdates {
    checking: Arc<AtomicBool>,
    deferred_running: Arc<AtomicBool>,
    deferred_rerun: Arc<AtomicBool>,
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

    /// Held while one automatic update is started, whichever check found it.
    pub(super) async fn one_update_at_a_time(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.applying.lock().await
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

    /// True when `(owner, installation_id)` has a deferred or non-terminal in-flight Store update.
    pub fn has_pending(&self, owner: &str, installation_id: &str) -> bool {
        let state = self.lock();
        let key = (owner.to_owned(), installation_id.to_owned());
        state.deferred.contains_key(&key) || state.in_flight.contains_key(&key)
    }

    /// True when `owner` has any deferred or non-terminal in-flight Store update waiting.
    pub fn has_any_pending(&self, owner: &str) -> bool {
        let state = self.lock();
        state
            .deferred
            .keys()
            .chain(state.in_flight.keys())
            .any(|(entry_owner, _)| entry_owner == owner)
    }

    /// True when `owner` has any non-terminal in-flight automatic Store update.
    pub fn has_any_in_flight(&self, owner: &str) -> bool {
        self.lock()
            .in_flight
            .keys()
            .any(|(entry_owner, _)| entry_owner == owner)
    }

    /// Clears deferred and failed cooldown entries when the user/agent explicitly retries or
    /// installs the App manually. Retained non-terminal `in_flight` operations stay gated until
    /// their durable status settles to terminal.
    pub fn clear_app(&self, owner: &str, installation_id: &str) {
        let mut state = self.lock();
        let key = (owner.to_owned(), installation_id.to_owned());
        state.deferred.remove(&key);
        state.failed.remove(&key);
    }

    fn record_in_flight(&self, owner: &str, entry: InFlightAutoUpdate) {
        let mut state = self.lock();
        let key = (owner.to_owned(), entry.update.installation_id.clone());
        state.deferred.remove(&key);
        state.in_flight.insert(key, entry);
    }

    fn get_in_flight(&self, owner: &str, installation_id: &str) -> Option<InFlightAutoUpdate> {
        self.lock()
            .in_flight
            .get(&(owner.to_owned(), installation_id.to_owned()))
            .cloned()
    }

    /// Updates the last observed `(phase, attempt)` progress marker and returns how long the
    /// operation has stayed without progress.
    fn observe_in_flight_progress(
        &self,
        owner: &str,
        installation_id: &str,
        phase: InstallPhase,
        attempt: Option<&str>,
    ) -> Duration {
        let mut state = self.lock();
        let key = (owner.to_owned(), installation_id.to_owned());
        let Some(entry) = state.in_flight.get_mut(&key) else {
            return Duration::ZERO;
        };
        if entry.last_progress_phase != Some(phase)
            || entry.last_progress_attempt.as_deref() != attempt
        {
            entry.last_progress_phase = Some(phase);
            entry.last_progress_attempt = attempt.map(str::to_owned);
            entry.last_progress_at = Instant::now();
        }
        entry.last_progress_at.elapsed()
    }

    fn in_flight_installations(&self, owner: &str, only_installation: Option<&str>) -> Vec<String> {
        self.lock()
            .in_flight
            .keys()
            .filter(|(entry_owner, inst)| {
                entry_owner == owner && only_installation.is_none_or(|only| only == inst)
            })
            .map(|(_, inst)| inst.clone())
            .collect()
    }

    fn finish_in_flight_committed(&self, owner: &str, installation_id: &str) {
        let mut state = self.lock();
        let key = (owner.to_owned(), installation_id.to_owned());
        state.in_flight.remove(&key);
        state.deferred.remove(&key);
        state.failed.remove(&key);
    }

    /// The owner has the question now: the update no longer holds back other Apps.
    fn finish_in_flight_asked(&self, owner: &str, installation_id: &str) {
        let mut state = self.lock();
        let key = (owner.to_owned(), installation_id.to_owned());
        state.in_flight.remove(&key);
        state.deferred.remove(&key);
    }

    fn finish_in_flight_failed(&self, owner: &str, update: &PendingStoreUpdate) {
        let mut state = self.lock();
        let key = (owner.to_owned(), update.installation_id.clone());
        state.in_flight.remove(&key);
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

    fn settle_limit(&self) -> Duration {
        self.lock().settle_limit
    }

    fn stalled_cancel_after(&self) -> Duration {
        self.lock().stalled_cancel_after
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
    pub fn set_max_defer_for_test(&self, max_defer: Duration) {
        self.lock().max_defer = max_defer;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_settle_limit_for_test(&self, limit: Duration) {
        self.lock().settle_limit = limit;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_stalled_cancel_after_for_test(&self, limit: Duration) {
        self.lock().stalled_cancel_after = limit;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn in_flight_request_id_for_test(
        &self,
        owner: &str,
        installation_id: &str,
    ) -> Option<String> {
        self.lock()
            .in_flight
            .get(&(owner.to_owned(), installation_id.to_owned()))
            .map(|entry| entry.request_id.clone())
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
            .has_in_flight_operation(owner, installation_id)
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
                .unwrap_or(true)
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

    // Reconcile any retained non-terminal auto-update operations before scanning for new work.
    {
        let _apply_guard = deferred.applying.lock().await;
        let _ = reconcile_all_in_flight_locked(runtime, owner, &deferred).await;
    }

    let Ok(installed) = load_installed_map(runtime, owner).await else {
        return;
    };
    if installed.is_empty() {
        return;
    }

    let check_store = runtime.durable_state_store().clone();
    let check_owner = owner.to_owned();
    let Some(asked) = load_update_questions(runtime, owner).await else {
        return;
    };
    let questions = asked.clone();
    let eligible: Vec<(String, InstalledAppInfo, bool)> = tokio::task::spawn_blocking(move || {
        installed
            .into_iter()
            .filter_map(|(app_id, info)| {
                if info.pending_update && !waits_for_owner(&questions, &info.installation_id) {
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

    let eligible: Vec<_> = eligible
        .into_iter()
        .filter(|(_, info, _)| {
            deferred
                .get_in_flight(owner, &info.installation_id)
                .is_none()
        })
        .collect();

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
        if already_asked(&asked, &info.installation_id, &entry.package_sha256) {
            continue;
        }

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

    // Condition 4: apply eligible updates strictly one after the other. First reconcile any
    // previously retained non-terminal operation; if any remains open, defer remaining candidates
    // so they run only after it reaches terminal status.
    if deferred.has_any_in_flight(owner) {
        let _apply_guard = deferred.applying.lock().await;
        let _ = reconcile_all_in_flight_locked(runtime, owner, &deferred).await;
    }
    for pending in ready_now {
        if runtime.is_shutting_down() {
            return;
        }
        if deferred.has_any_in_flight(owner) {
            if deferred
                .get_in_flight(owner, &pending.installation_id)
                .is_none()
            {
                deferred.defer(owner, pending);
            }
            continue;
        }
        apply_single_store_update(runtime, owner, pending).await;
    }
}

/// Signals a single-flight background task to apply deferred/in-flight automatic Store updates
/// for `owner` without blocking the caller (for example `AppWakePump`'s inbox delivery pass).
pub fn trigger_deferred_store_updates(runtime: &KernelRuntimeState, owner: String) {
    if runtime.is_shutting_down() {
        return;
    }
    let deferred = runtime.app_control().deferred_store_updates().clone();
    if !deferred.has_any_pending(&owner) && !deferred.has_any_in_flight(&owner) {
        return;
    }
    deferred.deferred_rerun.store(true, Ordering::Release);
    if deferred
        .deferred_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let runtime = runtime.clone();
    tokio::spawn(async move {
        struct RunningGuard(Arc<AtomicBool>);
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        loop {
            let guard = RunningGuard(Arc::clone(&deferred.deferred_running));
            deferred.deferred_rerun.store(false, Ordering::Release);
            apply_deferred_store_updates(&runtime, &owner, None).await;
            drop(guard);
            if runtime.is_shutting_down() || !deferred.deferred_rerun.load(Ordering::Acquire) {
                break;
            }
            if deferred
                .deferred_running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                break;
            }
        }
    });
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
    let has_any = deferred.has_any_in_flight(owner)
        || match only_installation {
            Some(inst) => deferred.has_pending(owner, inst),
            None => deferred.has_any_pending(owner),
        };
    if !has_any {
        return;
    }
    {
        let _apply_guard = deferred.applying.lock().await;
        if reconcile_all_in_flight_locked(runtime, owner, &deferred).await {
            return;
        }
    }
    let (entries, max_defer) = deferred.snapshot_deferred(owner, only_installation);
    for entry in entries {
        if runtime.is_shutting_down() || deferred.has_any_in_flight(owner) {
            return;
        }
        let inst = &entry.update.installation_id;
        let now_ms = crate::session::unix_epoch_ms();
        if is_app_in_use(runtime, owner, inst, now_ms).await {
            let past_ceiling = entry.first_deferred_at.elapsed() >= max_defer;
            if !past_ceiling || is_app_actively_busy(runtime, owner, inst, now_ms).await {
                continue;
            }
        }
        apply_single_store_update(runtime, owner, entry.update).await;
    }
}

/// The owner's update questions; `None` when they cannot be read, and then nothing may be asked.
pub(super) async fn load_update_questions(
    runtime: &KernelRuntimeState,
    owner: &str,
) -> Option<Vec<AppUpdateQuestion>> {
    let store = runtime.durable_state_store().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || store.app_update_questions(&owner))
        .await
        .ok()
        .and_then(Result::ok)
}

/// Withdraws the unanswered question about this App, right before another update of it begins or
/// once the App is removed: the owner never has two about one App, nor one about an App they removed.
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub(crate) async fn withdraw_open_question(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
) {
    for question in load_update_questions(runtime, owner)
        .await
        .unwrap_or_default()
    {
        if question.open && question.installation_id == installation_id {
            let _ = runtime
                .app_control()
                .installs()
                .cancel_operation(runtime, owner, &question.request_id)
                .await;
        }
    }
}

async fn should_defer_now(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
    needs_contract_update: bool,
    deferred: &DeferredStoreUpdates,
) -> bool {
    if needs_contract_update {
        return false;
    }
    let now_ms = crate::session::unix_epoch_ms();
    if !is_app_in_use(runtime, owner, installation_id, now_ms).await {
        return false;
    }
    let (snapshot, max_defer) = deferred.snapshot_deferred(owner, Some(installation_id));
    let past_ceiling = snapshot
        .first()
        .is_some_and(|item| item.first_deferred_at.elapsed() >= max_defer);
    !past_ceiling || is_app_actively_busy(runtime, owner, installation_id, now_ms).await
}

/// Whether this kernel still cannot run the installed release and nobody has begun, or asked the
/// owner about, this update of it.
async fn still_cannot_run(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
    generation: u64,
    package_digest: &str,
) -> bool {
    let Ok(installed) = load_installed_map(runtime, owner).await else {
        return false;
    };
    let Some(questions) = load_update_questions(runtime, owner).await else {
        return false;
    };
    let unchanged = installed.values().any(|info| {
        info.installation_id == installation_id
            && info.generation == generation
            && (!info.pending_update || waits_for_owner(&questions, installation_id))
    });
    if !unchanged || already_asked(&questions, installation_id, package_digest) {
        return false;
    }
    let store = runtime.durable_state_store().clone();
    let (owner, installation) = (owner.to_owned(), installation_id.to_owned());
    tokio::task::spawn_blocking(move || store.active_app_needs_update(&owner, &installation))
        .await
        .unwrap_or(false)
}

async fn revalidate_candidate(
    runtime: &KernelRuntimeState,
    owner: &str,
    pending: &PendingStoreUpdate,
) -> CandidateValidity {
    let Ok(installed) = load_installed_map(runtime, owner).await else {
        return CandidateValidity::ReadFailed;
    };
    let Some(current) = installed
        .get(&pending.app_id)
        .filter(|info| info.installation_id == pending.installation_id)
        .cloned()
    else {
        return CandidateValidity::Stale;
    };
    let Some(questions) = load_update_questions(runtime, owner).await else {
        return CandidateValidity::ReadFailed;
    };
    if current.generation != pending.generation
        || (current.pending_update && !waits_for_owner(&questions, &current.installation_id))
        || already_asked(
            &questions,
            &current.installation_id,
            &pending.package_sha256,
        )
        || current.package_digest == pending.package_sha256
        || !is_newer_semver(&pending.target_version, &current.version)
        || current.publisher_id != pending.verified_key.publisher_id
    {
        return CandidateValidity::Stale;
    }
    let store = runtime.durable_state_store().clone();
    let owner_owned = owner.to_owned();
    let inst_owned = current.installation_id.clone();
    let pub_owned = current.publisher_id.clone();
    let key_owned = pending.verified_key.key_id.clone();
    let Ok((source, trusted, needs_contract_update)) = tokio::task::spawn_blocking(move || {
        let source = store.latest_committed_app_install_source(&owner_owned, &inst_owned);
        let trusted = store
            .trusted_app_publisher(&owner_owned, &pub_owned, &key_owned)
            .is_ok();
        let needs_contract_update = store.active_app_needs_update(&owner_owned, &inst_owned);
        (source, trusted, needs_contract_update)
    })
    .await
    else {
        return CandidateValidity::ReadFailed;
    };
    if source != Some(AcquisitionSource::Library) || !trusted {
        return CandidateValidity::Stale;
    }
    CandidateValidity::Valid {
        current,
        needs_contract_update,
    }
}

async fn sync_store_installs(runtime: &KernelRuntimeState, owner: &str) {
    let sync_store = runtime.durable_state_store().clone();
    let sync_installs = runtime.app_control().store_installs().clone();
    let sync_owner = owner.to_owned();
    let _ = tokio::task::spawn_blocking(move || sync_installs.read(&sync_store, &sync_owner)).await;
}

async fn restart_worker_after_terminal_rollback(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
    was_running: bool,
) {
    // Condition 5: if a terminal failed update drained a running worker before rolling back
    // (for example a failing migration), restore the old active worker so it goes on running
    // with its rolled-back data immediately.
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    if was_running
        && runtime
            .app_control()
            .active_app_lease(owner, installation_id)
            .is_none()
    {
        let lifecycle = runtime.app_control().lifecycle().clone();
        let restart_owner = owner.to_owned();
        let restart_inst = installation_id.to_owned();
        let handle = tokio::runtime::Handle::current();
        let _ = tokio::task::spawn_blocking(move || {
            lifecycle.start_on_demand_blocking(&restart_owner, &restart_inst, handle)
        })
        .await;
    }
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    let _ = (runtime, owner, installation_id, was_running);
}

/// Reconciles every retained non-terminal auto-update operation for `owner` under the sequential
/// apply lock. Returns `true` if any operation for `owner` is still non-terminal and must gate
/// all other Apps for `owner`.
async fn reconcile_all_in_flight_locked(
    runtime: &KernelRuntimeState,
    owner: &str,
    deferred: &DeferredStoreUpdates,
) -> bool {
    for inst in deferred.in_flight_installations(owner, None) {
        if runtime.is_shutting_down() {
            return true;
        }
        let _ = reconcile_in_flight_locked(runtime, owner, &inst, deferred).await;
    }
    deferred.has_any_in_flight(owner)
}

/// Checks a retained non-terminal auto-update operation under the sequential apply lock.
/// Returns `true` while the operation is still non-terminal and must continue gating the owner.
async fn reconcile_in_flight_locked(
    runtime: &KernelRuntimeState,
    owner: &str,
    installation_id: &str,
    deferred: &DeferredStoreUpdates,
) -> bool {
    let Some(entry) = deferred.get_in_flight(owner, installation_id) else {
        return false;
    };
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    runtime.app_control().installs().pump(runtime).await;

    let read_op = || {
        let store = runtime.durable_state_store().clone();
        let owner_owned = owner.to_owned();
        let req_owned = entry.request_id.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                store
                    .first_app_install_status(&owner_owned, &req_owned)
                    .ok()
            })
            .await
            .ok()
            .flatten()
        }
    };

    let mut op = read_op().await;
    if op.as_ref().is_some_and(waits_for_answer) {
        deferred.finish_in_flight_asked(owner, installation_id);
        return false;
    }
    if let Some(current) = op.as_ref() {
        if matches!(
            current.phase,
            InstallPhase::Preparing | InstallPhase::AwaitingApproval | InstallPhase::Starting
        ) {
            let without_progress = deferred.observe_in_flight_progress(
                owner,
                installation_id,
                current.phase,
                current.attempt.as_deref(),
            );
            if without_progress >= deferred.stalled_cancel_after() {
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                {
                    let _ = runtime
                        .app_control()
                        .installs()
                        .cancel_operation(runtime, owner, &entry.request_id)
                        .await;
                    runtime.app_control().installs().pump(runtime).await;
                }
                #[cfg(not(any(
                    target_os = "macos",
                    all(target_os = "linux", target_env = "gnu")
                )))]
                {
                    let cancel_store = runtime.durable_state_store().clone();
                    let owner_owned = owner.to_owned();
                    let req_owned = entry.request_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        cancel_store.cancel_first_app_install(
                            &owner_owned,
                            &req_owned,
                            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(
                                || false,
                            ),
                        )
                    })
                    .await;
                }
                op = read_op().await;
            }
        }
    }

    match op.map(|current| current.phase) {
        Some(InstallPhase::Committed) => {
            deferred.finish_in_flight_committed(owner, installation_id);
            sync_store_installs(runtime, owner).await;
            false
        }
        Some(InstallPhase::Failed | InstallPhase::Cancelled) => {
            deferred.finish_in_flight_failed(owner, &entry.update);
            sync_store_installs(runtime, owner).await;
            restart_worker_after_terminal_rollback(
                runtime,
                owner,
                installation_id,
                entry.was_running,
            )
            .await;
            false
        }
        // Still running or status read failed: keep the operation retained and gated.
        _ => true,
    }
}

async fn apply_single_store_update(
    runtime: &KernelRuntimeState,
    owner: &str,
    pending: PendingStoreUpdate,
) {
    let deferred = runtime.app_control().deferred_store_updates().clone();
    let _apply_guard = deferred.applying.lock().await;

    if reconcile_all_in_flight_locked(runtime, owner, &deferred).await {
        if deferred
            .get_in_flight(owner, &pending.installation_id)
            .is_none()
        {
            deferred.defer(owner, pending);
        }
        return;
    }

    // Re-read current installation state (generation, source, trust, contract status) under the
    // sequential apply lock so we never overwrite a file-installed or manually updated App.
    let (current, needs_contract_update) =
        match revalidate_candidate(runtime, owner, &pending).await {
            CandidateValidity::Valid {
                current,
                needs_contract_update,
            } => (current, needs_contract_update),
            CandidateValidity::Stale => {
                deferred.clear_app(owner, &pending.installation_id);
                return;
            }
            CandidateValidity::ReadFailed => return,
        };

    if should_defer_now(
        runtime,
        owner,
        &current.installation_id,
        needs_contract_update,
        &deferred,
    )
    .await
    {
        deferred.defer(owner, pending);
        return;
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
    let prior_phase = tokio::task::spawn_blocking(move || {
        lookup_store
            .first_app_install_status(&lookup_owner, &lookup_req_id)
            .ok()
            .map(|op| op.phase)
    })
    .await
    .ok()
    .flatten();
    if let Some(phase) = prior_phase {
        match phase {
            InstallPhase::Committed => deferred.clear_app(owner, &pending.installation_id),
            InstallPhase::Failed | InstallPhase::Cancelled => deferred.mark_failed(owner, &pending),
            _ => {
                deferred.record_in_flight(
                    owner,
                    InFlightAutoUpdate {
                        update: pending,
                        request_id,
                        was_running: false,
                        last_progress_phase: Some(phase),
                        last_progress_attempt: None,
                        last_progress_at: Instant::now(),
                    },
                );
            }
        }
        return;
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    let was_running = runtime
        .app_control()
        .active_app_lease(owner, &current.installation_id)
        .is_some();
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    let was_running = false;

    let install = StoreInstall {
        owner: owner.to_owned(),
        package_url: pending.package_url.clone(),
        package_sha256: pending.package_sha256.clone(),
        package_bytes: pending.package_bytes,
        verified_key: pending.verified_key.clone(),
        existing: Some(current),
        request_id: request_id.clone(),
        target_session: String::new(),
        consent: InstallConsent::AskOwner,
        enroll_publisher: false,
        auto_update_gate: Some(AutoUpdateBeginGate::Store {
            owner: owner.to_owned(),
            pending: Box::new(pending.clone()),
            deferred: deferred.clone(),
        }),
    };
    let run = runtime.app_control().store_installs().begin(
        owner,
        &pending.app_id,
        &pending.target_version,
        &request_id,
    );
    match install.run(runtime, &run).await {
        Ok(_) => {
            deferred.record_in_flight(
                owner,
                InFlightAutoUpdate {
                    update: pending.clone(),
                    request_id: request_id.clone(),
                    was_running,
                    last_progress_phase: Some(InstallPhase::Preparing),
                    last_progress_attempt: None,
                    last_progress_at: Instant::now(),
                },
            );
            run.handed_over();
            let outcome =
                await_update_terminal(runtime, owner, &request_id, deferred.settle_limit()).await;
            sync_store_installs(runtime, owner).await;
            match outcome {
                SettleOutcome::Committed => {
                    deferred.finish_in_flight_committed(owner, &pending.installation_id);
                }
                SettleOutcome::OwnerAsked => {
                    deferred.finish_in_flight_asked(owner, &pending.installation_id);
                }
                SettleOutcome::TerminalFailed => {
                    deferred.finish_in_flight_failed(owner, &pending);
                    restart_worker_after_terminal_rollback(
                        runtime,
                        owner,
                        &pending.installation_id,
                        was_running,
                    )
                    .await;
                }
                SettleOutcome::StillPending => {
                    // Timeout, shutdown, or transient status read failure: keep the in-flight
                    // operation retained so subsequent passes wait for terminal status and never
                    // start a second update or restart the worker prematurely.
                }
            }
        }
        Err(DaemonError::LocalTransport { operation, .. })
            if operation == AUTO_UPDATE_DEFERRED_CODE =>
        {
            run.discard();
            deferred.defer(owner, pending);
        }
        Err(DaemonError::LocalTransport { operation, .. })
            if operation == AUTO_UPDATE_STALE_CODE =>
        {
            run.discard();
            deferred.clear_app(owner, &pending.installation_id);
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

/// Whether the owner has been asked about this operation and has not answered.
pub(super) fn waits_for_answer(operation: &InstallOperation) -> bool {
    operation.phase == InstallPhase::AwaitingApproval && operation.interaction_id.is_some()
}

async fn await_update_terminal(
    runtime: &KernelRuntimeState,
    owner: &str,
    request_id: &str,
    settle_limit: Duration,
) -> SettleOutcome {
    let deadline = Instant::now() + settle_limit;
    loop {
        if runtime.is_shutting_down() || Instant::now() >= deadline {
            return SettleOutcome::StillPending;
        }
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        runtime.app_control().installs().pump(runtime).await;

        let store = runtime.durable_state_store().clone();
        let owner_owned = owner.to_owned();
        let req_owned = request_id.to_owned();
        let operation = tokio::task::spawn_blocking(move || {
            store
                .first_app_install_status(&owner_owned, &req_owned)
                .ok()
        })
        .await
        .ok()
        .flatten();
        if operation.as_ref().is_some_and(waits_for_answer) {
            return SettleOutcome::OwnerAsked;
        }
        match operation.map(|op| op.phase) {
            Some(InstallPhase::Committed) => return SettleOutcome::Committed,
            Some(InstallPhase::Failed | InstallPhase::Cancelled) => {
                return SettleOutcome::TerminalFailed;
            }
            Some(_) | None => {}
        }
        if runtime.is_shutting_down() || Instant::now() >= deadline {
            return SettleOutcome::StillPending;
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
