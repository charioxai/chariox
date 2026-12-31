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

use chariox_app_package::{
    ActionDeclaration, Capabilities, ConnectionAccess, CredentialRoute, CriticalValidation,
    EffectRoute, EventRouting, GraphqlRoute, HarnessAccess, Limits, NetworkDestination,
    ReleaseManifest, ScheduleAccess, SignIn, SignInEndpoint, TcpAccess, TrustedPublisher,
    WorkspaceAccess,
};
use chariox_app_runtime::installation::channel::AcquisitionSource;
use sha2::{Digest, Sha256};

use super::{
    load_installed_map, resolve_package_url, resolve_verified_catalog, store_error,
    InstalledAppInfo, StoreInstall,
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
/// Upper bound without progress before a still-non-terminal automatic update is cancelled
/// through the kernel's normal cancel + cleanup path so the old version keeps running and
/// later automatic updates can proceed.
const STALLED_AUTO_UPDATE_LIMIT: Duration = Duration::from_secs(10 * 60);
const SEQUENTIAL_SETTLE_POLL: Duration = Duration::from_millis(25);

const AUTO_UPDATE_REQUEST_PREFIX: &str = "store-auto-update-";
const CONTRACT_UPDATE_REQUEST_PREFIX: &str = "store-contract-update-";
const AUTO_UPDATE_DEFERRED_CODE: &str = "auto_update_deferred";
const AUTO_UPDATE_STALE_CODE: &str = "auto_update_stale";
pub(super) const AUTO_UPDATE_REQUIRES_CONSENT_CODE: &str = "auto_update_requires_consent";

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

/// Automatic Store updates only proceed when the candidate asks for the same rights or fewer
/// than the installed release. Any expansion leaves the installed version running so the Store
/// offers a manual `Update` press as consent.
pub(super) async fn ensure_auto_update_rights_within_installed(
    runtime: &KernelRuntimeState,
    installed_package_digest: &str,
    candidate_archive_bytes: &[u8],
) -> Result<(), DaemonError> {
    let (candidate, cand_actions) = chariox_app_package::inspect_manifest_and_actions(
        candidate_archive_bytes,
        &Limits::default(),
    )
    .map_err(|err| {
        store_error(
            AUTO_UPDATE_REQUIRES_CONSENT_CODE,
            format!("Could not inspect candidate App manifest: {err}"),
        )
    })?;
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    let (installed, inst_actions) = {
        let db_path = runtime.durable_state_store().path().to_path_buf();
        let digest = installed_package_digest.to_owned();
        tokio::task::spawn_blocking(
            move || -> Result<(ReleaseManifest, Vec<ActionDeclaration>), DaemonError> {
                let store =
                    chariox_app_runtime::release_store::ReleaseStore::open_or_create(&db_path)
                        .map_err(|err| {
                            store_error(
                                AUTO_UPDATE_REQUIRES_CONSENT_CODE,
                                format!("Could not open installed App release store: {err}"),
                            )
                        })?;
                let bytes = store
                    .open_stored_archive(&digest)
                    .and_then(|mut archive| archive.read_bytes())
                    .map_err(|err| {
                        store_error(
                            AUTO_UPDATE_REQUIRES_CONSENT_CODE,
                            format!("Could not read installed App package for rights check: {err}"),
                        )
                    })?;
                chariox_app_package::inspect_manifest_and_actions(&bytes, &Limits::default())
                    .map_err(|err| {
                        store_error(
                            AUTO_UPDATE_REQUIRES_CONSENT_CODE,
                            format!("Could not inspect installed App manifest: {err}"),
                        )
                    })
            },
        )
        .await
        .map_err(|_| {
            store_error(
                AUTO_UPDATE_REQUIRES_CONSENT_CODE,
                "Installed App rights inspection task failed",
            )
        })??
    };
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    let (installed, inst_actions): (ReleaseManifest, Vec<ActionDeclaration>) = {
        let _ = (runtime, installed_package_digest);
        return Err(store_error(
            AUTO_UPDATE_REQUIRES_CONSENT_CODE,
            "App rights inspection is not supported on this platform",
        ));
    };
    let cand_caps = match &candidate {
        ReleaseManifest::Node(m) => &m.capabilities,
        ReleaseManifest::Wasm(m) => &m.capabilities,
    };
    let inst_caps = match &installed {
        ReleaseManifest::Node(m) => &m.capabilities,
        ReleaseManifest::Wasm(m) => &m.capabilities,
    };
    if let Err(right) = rights_within_installed(cand_caps, &cand_actions, inst_caps, &inst_actions)
    {
        return Err(store_error(
            AUTO_UPDATE_REQUIRES_CONSENT_CODE,
            format!("New App version requests additional right ({right}); update manually from the Store"),
        ));
    }
    Ok(())
}

fn rights_within_installed(
    cand_caps: &Capabilities,
    cand_actions: &[ActionDeclaration],
    inst_caps: &Capabilities,
    inst_actions: &[ActionDeclaration],
) -> Result<(), String> {
    capabilities_within_installed_reason(cand_caps, inst_caps)?;
    protected_routes_within_installed(cand_caps, cand_actions, inst_actions)
}

fn protected_routes_within_installed(
    cand_caps: &Capabilities,
    cand_actions: &[ActionDeclaration],
    inst_actions: &[ActionDeclaration],
) -> Result<(), String> {
    let cand_has_origin = |origin: &str| cand_caps.network.iter().any(|dest| dest.origin == origin);
    for inst_action in inst_actions {
        let ActionDeclaration {
            name: _,
            input_schema: _,
            critical_validation:
                Some(CriticalValidation {
                    reason: _,
                    user_verification: inst_uv,
                }),
            effect_routes: inst_routes,
        } = inst_action
        else {
            continue;
        };
        for inst_route in inst_routes {
            let EffectRoute {
                origin,
                method,
                path,
                connection,
            } = inst_route;
            if !cand_has_origin(origin) {
                continue;
            }
            let preserved = cand_actions.iter().any(|cand_action| {
                let ActionDeclaration {
                    name: _,
                    input_schema: _,
                    critical_validation:
                        Some(CriticalValidation {
                            reason: _,
                            user_verification: cand_uv,
                        }),
                    effect_routes: cand_routes,
                } = cand_action
                else {
                    return false;
                };
                (!*inst_uv || *cand_uv)
                    && cand_routes.iter().any(|cand_route| {
                        let EffectRoute {
                            origin: co,
                            method: cm,
                            path: cp,
                            connection: cc,
                        } = cand_route;
                        co == origin && cm == method && cp == path && cc == connection
                    })
            });
            if !preserved {
                return Err(format!(
                    "protected route criticalValidation weakened or dropped for {origin} {path}"
                ));
            }
        }
    }
    Ok(())
}

fn graphql_within_installed(cand: &GraphqlRoute, inst: &GraphqlRoute) -> bool {
    let GraphqlRoute { queries, mutations } = cand;
    let GraphqlRoute {
        queries: inst_queries,
        mutations: inst_mutations,
    } = inst;
    queries.iter().all(|(f, s)| inst_queries.get(f) == Some(s))
        && mutations
            .iter()
            .all(|(f, s)| inst_mutations.get(f) == Some(s))
}

fn route_within_installed(cand: &CredentialRoute, inst: &CredentialRoute) -> bool {
    let CredentialRoute {
        method,
        path,
        safety,
        redirect_hosts,
        graphql,
    } = cand;
    let CredentialRoute {
        method: inst_method,
        path: inst_path,
        safety: inst_safety,
        redirect_hosts: inst_redirects,
        graphql: inst_graphql,
    } = inst;
    method == inst_method
        && path == inst_path
        && safety == inst_safety
        && redirect_hosts.iter().all(|h| inst_redirects.contains(h))
        && match (graphql, inst_graphql) {
            (None, None) => true,
            (Some(cg), Some(ig)) => graphql_within_installed(cg, ig),
            _ => false,
        }
}

fn network_dest_within_installed(cand: &NetworkDestination, inst: &NetworkDestination) -> bool {
    let NetworkDestination {
        origin,
        methods,
        credential,
        routes,
    } = cand;
    let NetworkDestination {
        origin: inst_origin,
        methods: inst_methods,
        credential: inst_credential,
        routes: inst_routes,
    } = inst;
    origin == inst_origin
        && credential == inst_credential
        && methods.iter().all(|m| inst_methods.contains(m))
        && routes
            .iter()
            .all(|cr| inst_routes.iter().any(|ir| route_within_installed(cr, ir)))
}

fn sign_in_endpoint_matches(cand: &SignInEndpoint, inst: &SignInEndpoint) -> bool {
    let SignInEndpoint {
        host,
        port,
        starttls,
    } = cand;
    let SignInEndpoint {
        host: inst_host,
        port: inst_port,
        starttls: inst_starttls,
    } = inst;
    host == inst_host && port == inst_port && starttls == inst_starttls
}

fn sign_in_within_installed(cand: &SignIn, inst: &SignIn) -> bool {
    let SignIn {
        id,
        provider,
        credential,
        scopes,
        endpoints,
    } = cand;
    let SignIn {
        id: inst_id,
        provider: inst_provider,
        credential: inst_credential,
        scopes: inst_scopes,
        endpoints: inst_endpoints,
    } = inst;
    id == inst_id
        && provider == inst_provider
        && credential == inst_credential
        && scopes.iter().all(|s| inst_scopes.contains(s))
        && endpoints.iter().all(|e| {
            inst_endpoints
                .iter()
                .any(|ie| sign_in_endpoint_matches(e, ie))
        })
}

fn capabilities_within_installed_reason(
    candidate: &Capabilities,
    installed: &Capabilities,
) -> Result<(), String> {
    let Capabilities {
        network,
        clipboard,
        external_files,
        workflows,
        agents,
        connections,
        event_routing,
        schedules,
        workspace,
        harnesses,
        tcp,
        sign_in,
        voice,
        device_camera,
        device_sound,
        contacts,
    } = candidate;
    if let Some(dest) = network.iter().find(|c| {
        !installed
            .network
            .iter()
            .any(|i| network_dest_within_installed(c, i))
    }) {
        return Err(format!("network destination {}", dest.origin));
    }
    if !clipboard.iter().all(|x| installed.clipboard.contains(x)) {
        return Err("clipboard".into());
    }
    if !external_files
        .iter()
        .all(|x| installed.external_files.contains(x))
    {
        return Err("external_files".into());
    }
    if !workflows.iter().all(|x| installed.workflows.contains(x)) {
        return Err("workflows".into());
    }
    if !agents.iter().all(|x| installed.agents.contains(x)) {
        return Err("agents".into());
    }
    for ConnectionAccess { generator, actions } in connections {
        let ok = actions.iter().all(|act| {
            installed.connections.iter().any(|inst| {
                let ConnectionAccess {
                    generator: inst_gen,
                    actions: inst_acts,
                } = inst;
                inst_gen == generator && inst_acts.contains(act)
            })
        });
        if !ok {
            return Err(format!("connection {generator}"));
        }
    }
    if let Some(EventRouting {
        generator,
        incoming,
        max_routes,
    }) = event_routing
    {
        let ok = installed.event_routing.as_ref().is_some_and(|inst| {
            let EventRouting {
                generator: inst_gen,
                incoming: inst_in,
                max_routes: inst_max,
            } = inst;
            generator == inst_gen
                && max_routes <= inst_max
                && incoming.iter().all(|ev| inst_in.contains(ev))
        });
        if !ok {
            return Err(format!("event_routing {generator}"));
        }
    }
    if let Some(ScheduleAccess {
        incoming,
        max_schedules,
    }) = schedules
    {
        let ok = installed.schedules.as_ref().is_some_and(|inst| {
            let ScheduleAccess {
                incoming: inst_in,
                max_schedules: inst_max,
            } = inst;
            max_schedules <= inst_max && incoming.iter().all(|ev| inst_in.contains(ev))
        });
        if !ok {
            return Err("schedules".into());
        }
    }
    if let Some(WorkspaceAccess { credential }) = workspace {
        let ok = installed.workspace.as_ref().is_some_and(|inst| {
            let WorkspaceAccess {
                credential: inst_cred,
            } = inst;
            credential == inst_cred
        });
        if !ok {
            return Err(format!("workspace {credential}"));
        }
    }
    if let Some(HarnessAccess { scope, providers }) = harnesses {
        let ok = installed.harnesses.as_ref().is_some_and(|inst| {
            let HarnessAccess {
                scope: inst_scope,
                providers: inst_providers,
            } = inst;
            scope <= inst_scope && providers.iter().all(|p| inst_providers.contains(p))
        });
        if !ok {
            return Err("harnesses".into());
        }
    }
    if let Some(TcpAccess {
        allowed_ports,
        allow_dynamic_hosts,
        dns_srv_prefixes,
        require_tls,
        allow_start_tls,
    }) = tcp
    {
        let ok = installed.tcp.as_ref().is_some_and(|inst| {
            let TcpAccess {
                allowed_ports: inst_ports,
                allow_dynamic_hosts: inst_dyn,
                dns_srv_prefixes: inst_srv,
                require_tls: inst_tls,
                allow_start_tls: inst_starttls,
            } = inst;
            allowed_ports.iter().all(|p| inst_ports.contains(p))
                && (!*allow_dynamic_hosts || *inst_dyn)
                && dns_srv_prefixes.iter().all(|p| inst_srv.contains(p))
                && (*require_tls || !*inst_tls)
                && (!*allow_start_tls || *inst_starttls)
        });
        if !ok {
            return Err("tcp".into());
        }
    }
    if let Some(entry) = sign_in.iter().find(|c| {
        !installed
            .sign_in
            .iter()
            .any(|i| sign_in_within_installed(c, i))
    }) {
        return Err(format!("sign_in {}", entry.id));
    }
    if !voice.iter().all(|x| installed.voice.contains(x)) {
        return Err("voice".into());
    }
    if *device_camera && !installed.device_camera {
        return Err("device_camera".into());
    }
    if *device_sound && !installed.device_sound {
        return Err("device_sound".into());
    }
    if contacts
        .as_ref()
        .is_some_and(|c| installed.contacts.as_ref() != Some(c))
    {
        return Err("contacts".into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn capabilities_within_installed(
    candidate: &Capabilities,
    installed: &Capabilities,
) -> bool {
    capabilities_within_installed_reason(candidate, installed).is_ok()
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

pub(super) struct AutoUpdateBeginGate {
    owner: String,
    pending: PendingStoreUpdate,
    deferred: DeferredStoreUpdates,
}

impl AutoUpdateBeginGate {
    pub(super) async fn check(&self, runtime: &KernelRuntimeState) -> Result<(), DaemonError> {
        if runtime.is_shutting_down() {
            return Err(store_error(
                AUTO_UPDATE_DEFERRED_CODE,
                "kernel is shutting down",
            ));
        }
        if self.deferred.has_any_in_flight(&self.owner) {
            return Err(store_error(
                AUTO_UPDATE_DEFERRED_CODE,
                "Another automatic App update is still settling",
            ));
        }
        match revalidate_candidate(runtime, &self.owner, &self.pending).await {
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
                    &self.owner,
                    &self.pending.installation_id,
                    needs_contract_update,
                    &self.deferred,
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
    if current.generation != pending.generation
        || current.pending_update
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
        owner_turn_consent: None,
        enroll_publisher: false,
        automatic: true,
        auto_update_gate: Some(AutoUpdateBeginGate {
            owner: owner.to_owned(),
            pending: pending.clone(),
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
        Err(DaemonError::LocalTransport { operation, message })
            if operation == AUTO_UPDATE_REQUIRES_CONSENT_CODE =>
        {
            run.discard();
            deferred.mark_failed(owner, &pending);
            crate::logging::warn_with_fields(
                "app.store.auto_update",
                "Holding back automatic Store update until manual approval",
                serde_json::json!({
                    "owner": owner,
                    "app_id": pending.app_id,
                    "version": pending.target_version,
                    "reason": message,
                }),
            );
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

    #[test]
    fn capabilities_subset_allows_same_or_fewer_and_rejects_any_expansion() {
        use chariox_app_package::{
            AssetAccess, ClipboardAccess, ConnectionAccess, ContactsAccess, EventRouting,
            ExternalFileAccess, GraphqlRoute, HarnessAccess, HarnessScope, HttpMethod,
            NetworkDestination, RouteSafety, ScheduleAccess, SignIn, SignInEndpoint, TcpAccess,
            VoiceCapability, WorkspaceAccess,
        };
        use std::collections::BTreeMap;

        let installed = Capabilities {
            network: vec![NetworkDestination {
                origin: "https://api.example.com".into(),
                methods: vec![HttpMethod::Get, HttpMethod::Post],
                credential: Some("api".into()),
                routes: vec![CredentialRoute {
                    method: HttpMethod::Post,
                    path: "/graphql".into(),
                    safety: RouteSafety::Write,
                    redirect_hosts: vec!["*.cdn.example.com".into()],
                    graphql: Some(GraphqlRoute {
                        queries: BTreeMap::from([("viewer".into(), RouteSafety::Read)]),
                        mutations: BTreeMap::from([("createItem".into(), RouteSafety::Write)]),
                    }),
                }],
            }],
            clipboard: vec![ClipboardAccess::Read],
            external_files: vec![ExternalFileAccess::UserSelected],
            workflows: vec![AssetAccess::Read],
            agents: vec![AssetAccess::Read],
            connections: vec![ConnectionAccess {
                generator: "dev.chariox.slack".into(),
                actions: vec!["post".into()],
            }],
            event_routing: Some(EventRouting {
                generator: "dev.chariox.github".into(),
                incoming: vec!["pr".into()],
                max_routes: 10,
            }),
            schedules: Some(ScheduleAccess {
                incoming: vec!["tick".into()],
                max_schedules: 4,
            }),
            workspace: Some(WorkspaceAccess {
                credential: "github".into(),
            }),
            harnesses: Some(HarnessAccess {
                scope: HarnessScope::AppData,
                providers: vec!["claude".into()],
            }),
            tcp: Some(TcpAccess {
                allowed_ports: vec![443, 993],
                allow_dynamic_hosts: false,
                dns_srv_prefixes: vec!["_imaps._tcp".into()],
                require_tls: true,
                allow_start_tls: false,
            }),
            sign_in: vec![SignIn {
                id: "google".into(),
                provider: "google".into(),
                credential: "mail".into(),
                scopes: vec!["mail.read".into()],
                endpoints: vec![SignInEndpoint {
                    host: "imap.gmail.com".into(),
                    port: 993,
                    starttls: false,
                }],
            }],
            voice: vec![VoiceCapability::Listen],
            device_camera: false,
            device_sound: false,
            contacts: None,
        };

        // Identical or strictly fewer rights are allowed.
        assert!(capabilities_within_installed(&installed, &installed));
        assert!(capabilities_within_installed(
            &Capabilities::default(),
            &installed
        ));
        let mut tightened = installed.clone();
        tightened.schedules.as_mut().unwrap().max_schedules = 2;
        tightened.event_routing.as_mut().unwrap().max_routes = 5;
        tightened.network[0].methods.pop();
        assert!(capabilities_within_installed(&tightened, &installed));

        // Every single capability expansion must be rejected.
        type CapabilityExpansion = (&'static str, Box<dyn FnOnce(&mut Capabilities)>);
        let expansions: Vec<CapabilityExpansion> = vec![
            (
                "new network origin",
                Box::new(|c| {
                    c.network.push(NetworkDestination {
                        origin: "https://other.example.com".into(),
                        methods: vec![HttpMethod::Get],
                        credential: None,
                        routes: Vec::new(),
                    });
                }),
            ),
            (
                "new network method",
                Box::new(|c| c.network[0].methods.push(HttpMethod::Delete)),
            ),
            (
                "new redirect host",
                Box::new(|c| {
                    c.network[0].routes[0]
                        .redirect_hosts
                        .push("*.evil.example.com".into())
                }),
            ),
            (
                "new graphql field",
                Box::new(|c| {
                    c.network[0].routes[0]
                        .graphql
                        .as_mut()
                        .unwrap()
                        .mutations
                        .insert("deleteAll".into(), RouteSafety::Destructive);
                    c.network[0].routes[0].safety = RouteSafety::Destructive;
                }),
            ),
            (
                "clipboard write",
                Box::new(|c| c.clipboard.push(ClipboardAccess::Write)),
            ),
            (
                "external_files folder",
                Box::new(|c| c.external_files.push(ExternalFileAccess::UserFolder)),
            ),
            (
                "workflows create",
                Box::new(|c| c.workflows.push(AssetAccess::Create)),
            ),
            (
                "agents create",
                Box::new(|c| c.agents.push(AssetAccess::Create)),
            ),
            (
                "new connection action",
                Box::new(|c| c.connections[0].actions.push("delete".into())),
            ),
            (
                "higher event_routing max_routes",
                Box::new(|c| c.event_routing.as_mut().unwrap().max_routes = 20),
            ),
            (
                "higher schedules max_schedules",
                Box::new(|c| c.schedules.as_mut().unwrap().max_schedules = 8),
            ),
            (
                "different workspace credential",
                Box::new(|c| c.workspace.as_mut().unwrap().credential = "other".into()),
            ),
            (
                "wider harness scope",
                Box::new(|c| c.harnesses.as_mut().unwrap().scope = HarnessScope::ApprovedFolders),
            ),
            (
                "new tcp port",
                Box::new(|c| c.tcp.as_mut().unwrap().allowed_ports.push(587)),
            ),
            (
                "tcp dynamic hosts",
                Box::new(|c| c.tcp.as_mut().unwrap().allow_dynamic_hosts = true),
            ),
            (
                "new sign_in scope",
                Box::new(|c| c.sign_in[0].scopes.push("mail.send".into())),
            ),
            (
                "new voice capability",
                Box::new(|c| c.voice.push(VoiceCapability::Speak)),
            ),
            ("device_camera", Box::new(|c| c.device_camera = true)),
            ("device_sound", Box::new(|c| c.device_sound = true)),
            (
                "contacts read",
                Box::new(|c| c.contacts = Some(ContactsAccess::Read)),
            ),
        ];
        for (label, mutate) in expansions {
            let mut expanded = installed.clone();
            mutate(&mut expanded);
            assert!(
                !capabilities_within_installed(&expanded, &installed),
                "expansion `{label}` must require manual Store consent"
            );
        }
    }

    #[test]
    fn capabilities_subset_rejects_lowered_route_safety() {
        use chariox_app_package::{
            CredentialRoute, GraphqlRoute, HttpMethod, NetworkDestination, RouteSafety,
        };
        use std::collections::BTreeMap;

        let installed = Capabilities {
            network: vec![NetworkDestination {
                origin: "https://api.example.com".into(),
                methods: vec![HttpMethod::Post],
                credential: Some("acct".into()),
                routes: vec![
                    CredentialRoute {
                        method: HttpMethod::Post,
                        path: "/v1/items".into(),
                        safety: RouteSafety::Write,
                        redirect_hosts: Vec::new(),
                        graphql: None,
                    },
                    CredentialRoute {
                        method: HttpMethod::Post,
                        path: "/graphql".into(),
                        safety: RouteSafety::Write,
                        redirect_hosts: Vec::new(),
                        graphql: Some(GraphqlRoute {
                            queries: BTreeMap::from([("viewer".into(), RouteSafety::Write)]),
                            mutations: BTreeMap::from([(
                                "deleteItem".into(),
                                RouteSafety::Destructive,
                            )]),
                        }),
                    },
                ],
            }],
            ..Capabilities::default()
        };

        // Equal safety passes.
        assert!(capabilities_within_installed(&installed, &installed));

        // REST route safety: a release that declares Read where Write was declared is approved
        // by the person in the Store.
        let mut lower_rest = installed.clone();
        lower_rest.network[0].routes[0].safety = RouteSafety::Read;
        assert!(
            !capabilities_within_installed(&lower_rest, &installed),
            "lowering CredentialRoute.safety must require manual Store consent"
        );

        // GraphQL query safety: Read instead of Write is approved in the Store.
        let mut lower_query = installed.clone();
        lower_query.network[0].routes[1]
            .graphql
            .as_mut()
            .unwrap()
            .queries
            .insert("viewer".into(), RouteSafety::Read);
        assert!(
            !capabilities_within_installed(&lower_query, &installed),
            "lowering GraphQL query safety must require manual Store consent"
        );

        // GraphQL mutation safety: Write instead of Admin is approved in the Store.
        let mut lower_mutation = installed.clone();
        lower_mutation.network[0].routes[1]
            .graphql
            .as_mut()
            .unwrap()
            .mutations
            .insert("deleteItem".into(), RouteSafety::Write);
        assert!(
            !capabilities_within_installed(&lower_mutation, &installed),
            "lowering GraphQL mutation safety must require manual Store consent"
        );
    }
}
