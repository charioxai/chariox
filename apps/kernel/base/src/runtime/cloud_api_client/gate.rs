// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel-wide shared Cloud HTTP gate: enforces one per-minute request budget per
//! Cloud address, keeps a reserved slice free strictly for the person's own
//! interactive actions, coordinates one shared pause whenever Cloud answers HTTP
//! 429 (and waits + retries transparently), bounds/coalesces queued requests, and
//! persists active window + pause state across restarts and sibling kernels.

mod store;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::Notify;

use self::store::{
    default_gate_state_path, unix_now_ms, with_locked_gate_state, PersistedBucket,
    PersistedInFlightLease,
};
use crate::error::DaemonError;

/// Shared kernel-wide Cloud HTTP request budget per minute per Cloud address.
pub const CLOUD_HTTP_REQUESTS_PER_MINUTE: usize = 100;
/// Portion of `CLOUD_HTTP_REQUESTS_PER_MINUTE` kept free strictly for the
/// person's own interactive actions (sign-in/out, pairing, unlinking, machine
/// rebind, enrollment, interactive phone sign-in actions, interactive Store).
pub const CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE: usize = 10;

pub const CLOUD_HTTP_WINDOW: Duration = Duration::from_secs(60);
/// Maximum queued interactive (`Immediate`) waiters per Cloud address.
pub const CLOUD_HTTP_MAX_QUEUED_IMMEDIATE: usize = 64;
/// Maximum queued background waiters per Cloud address.
pub const CLOUD_HTTP_MAX_QUEUED_BACKGROUND: usize = 256;
/// Maximum automatic retries after Cloud responds HTTP 429 with `Retry-After`.
pub const CLOUD_HTTP_MAX_429_RETRIES: usize = 2;
/// Longest single `Retry-After` pause that a caller will automatically wait out and retry.
pub const CLOUD_HTTP_MAX_429_RETRY_WAIT: Duration = Duration::from_secs(30);

const DEFAULT_429_PAUSE: Duration = Duration::from_secs(5);
const MAX_RETRY_AFTER_PAUSE: Duration = Duration::from_secs(300);
const CROSS_PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Priority class for an outbound Cloud HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudHttpPriority {
    /// Strictly the person's own interactive actions (starting sign-in, signing
    /// out, explicit relay connect, pairing, unlinking / undo-unlink, machine
    /// rebind, enrollment, interactive phone sign-in actions, interactive Store).
    /// May use the full per-minute limit including the reserved 10 slots and
    /// wakes ahead of queued background requests.
    Immediate,
    /// Automatic and periodic background traffic (`/kernels/presence` heartbeats,
    /// `/auth/device/poll` polling, `/auth/kernel/migrate`, automatic `/relay/token`
    /// renewals & discovery tokens, directory reads, activity heartbeats,
    /// quiescence polls, context/owner checks, sign-in notice polling,
    /// control-plane polls, automatic Store updates).
    /// Capped at `CLOUD_HTTP_REQUESTS_PER_MINUTE - CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE`.
    Background,
}

/// Classifies a Cloud API path into `Immediate` (strictly the person's own
/// interactive actions) or `Background` (automatic/periodic traffic). Callers
/// with extra context (such as an explicit user-triggered `/relay/token` connect
/// vs an automatic renewal) may override the priority explicitly.
pub fn priority_for_cloud_path(path: &str) -> CloudHttpPriority {
    let route = path.split('?').next().unwrap_or(path);
    if route == "/auth/device/start"
        || route == "/auth/logout"
        || route == "/pairing-tokens"
        || route == "/clients/pair"
        || route == "/kernels/gateway-client"
        || route == "/kernels/unlink"
        || route == "/kernels/account/list"
        || route == "/kernels/account/unlink"
        || route == "/kernels/account/undo-unlink"
        || route == "/kernels/rebind-machine"
        || route == "/v1/kernels/runtime-identity"
        || route.starts_with("/v1/kernels/bootstrap/")
        || route.starts_with("/v1/kernel-enrollment")
        || (route.starts_with("/v1/phone-sign-ins") && route != "/v1/phone-sign-ins/notices")
    {
        CloudHttpPriority::Immediate
    } else {
        CloudHttpPriority::Background
    }
}

/// Returns a periodic coalescing key for routes whose stale queued copies
/// should be superseded whenever a newer call for the same Cloud address
/// arrives while the older one is still waiting in line.
pub fn coalesce_key_for_cloud_path(path: &str) -> Option<&'static str> {
    let route = path.split('?').next().unwrap_or(path);
    match route {
        "/kernels/presence" => Some("/kernels/presence"),
        "/v1/phone-sign-ins/notices" => Some("/v1/phone-sign-ins/notices"),
        "/v1/kernels/activity" => Some("/v1/kernels/activity"),
        "/v1/kernels/quiescence/poll" => Some("/v1/kernels/quiescence/poll"),
        _ => None,
    }
}

/// Extracts the normalized route path (without query string) from a full URL
/// or path, used as the request kind when evicting the oldest queued background
/// call of the same kind on a full queue.
fn cloud_route_key(url_or_api_url: &str) -> String {
    let trimmed = url_or_api_url.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        return parsed.path().to_string();
    }
    trimmed.split('?').next().unwrap_or(trimmed).to_string()
}

/// Normalizes a Cloud base URL or full request URL to its `scheme://host[:port]`
/// address key so every path to the same Cloud server shares one gate bucket.
pub fn cloud_address_key(url_or_api_url: &str) -> String {
    let trimmed = url_or_api_url.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(host) = parsed.host_str() {
            let scheme = parsed.scheme().to_ascii_lowercase();
            let host = host.to_ascii_lowercase();
            return match parsed.port() {
                Some(port) => format!("{scheme}://{host}:{port}"),
                None => format!("{scheme}://{host}"),
            };
        }
    }
    trimmed.trim_end_matches('/').to_ascii_lowercase()
}

/// Parses an HTTP `Retry-After` header value (delta-seconds or RFC 2822 HTTP-date)
/// into a bounded pause duration.
pub fn parse_retry_after_header(value: Option<&str>) -> Duration {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return DEFAULT_429_PAUSE;
    };
    if let Ok(seconds) = raw.parse::<u64>() {
        return Duration::from_secs(seconds).min(MAX_RETRY_AFTER_PAUSE);
    }
    if let Ok(target) = chrono::DateTime::parse_from_rfc2822(raw) {
        let delta = target.with_timezone(&Utc).signed_duration_since(Utc::now());
        return delta
            .to_std()
            .unwrap_or(Duration::ZERO)
            .min(MAX_RETRY_AFTER_PAUSE);
    }
    DEFAULT_429_PAUSE
}

/// Reasons a caller could not acquire a Cloud HTTP gate slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudHttpAcquireError {
    /// The bounded queue for this Cloud address and priority class is full.
    QueueFull,
    /// A newer periodic request with the same coalescing key took this queued slot.
    Superseded,
    /// The caller's explicit acquisition deadline elapsed before a slot opened.
    TimedOut,
}

impl CloudHttpAcquireError {
    pub fn into_daemon_error(self, operation: &'static str) -> DaemonError {
        let message = match self {
            Self::QueueFull => {
                "Cloud HTTP request queue is full; wait a moment and try again".to_string()
            }
            Self::Superseded => {
                "superseded by a newer periodic Cloud request for the same address".to_string()
            }
            Self::TimedOut => {
                "timed out waiting for a Cloud HTTP request slot; try again shortly".to_string()
            }
        };
        DaemonError::LocalTransport { operation, message }
    }
}

/// Options governing gate admission and automatic HTTP 429 retry for one Cloud call.
#[derive(Debug, Clone, Copy)]
pub struct CloudHttpRequestOptions<'a> {
    pub priority: CloudHttpPriority,
    pub coalesce_key: Option<&'a str>,
    pub max_429_retries: usize,
    pub max_429_retry_wait: Duration,
}

impl<'a> CloudHttpRequestOptions<'a> {
    pub fn for_path(path: &str) -> Self {
        Self {
            priority: priority_for_cloud_path(path),
            coalesce_key: coalesce_key_for_cloud_path(path),
            max_429_retries: CLOUD_HTTP_MAX_429_RETRIES,
            max_429_retry_wait: CLOUD_HTTP_MAX_429_RETRY_WAIT,
        }
    }

    pub fn with_priority(priority: CloudHttpPriority) -> Self {
        Self {
            priority,
            coalesce_key: None,
            max_429_retries: CLOUD_HTTP_MAX_429_RETRIES,
            max_429_retry_wait: CLOUD_HTTP_MAX_429_RETRY_WAIT,
        }
    }

    pub fn with_coalesce_key(mut self, key: Option<&'a str>) -> Self {
        self.coalesce_key = key;
        self
    }
}

/// Lightweight counters exposed for diagnostics and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CloudHttpGateSnapshot {
    pub total_admitted: u64,
    pub immediate_admitted: u64,
    pub background_admitted: u64,
    pub waited_requests: u64,
    pub total_wait_ms: u64,
    pub pauses_429: u64,
    pub queue_full_rejections: u64,
    pub coalesced_supersedes: u64,
    pub unused_releases: u64,
}

#[derive(Default)]
struct GateMetrics {
    total_admitted: AtomicU64,
    immediate_admitted: AtomicU64,
    background_admitted: AtomicU64,
    waited_requests: AtomicU64,
    total_wait_ms: AtomicU64,
    pauses_429: AtomicU64,
    queue_full_rejections: AtomicU64,
    coalesced_supersedes: AtomicU64,
    unused_releases: AtomicU64,
}

impl GateMetrics {
    fn snapshot(&self) -> CloudHttpGateSnapshot {
        CloudHttpGateSnapshot {
            total_admitted: self.total_admitted.load(Ordering::Relaxed),
            immediate_admitted: self.immediate_admitted.load(Ordering::Relaxed),
            background_admitted: self.background_admitted.load(Ordering::Relaxed),
            waited_requests: self.waited_requests.load(Ordering::Relaxed),
            total_wait_ms: self.total_wait_ms.load(Ordering::Relaxed),
            pauses_429: self.pauses_429.load(Ordering::Relaxed),
            queue_full_rejections: self.queue_full_rejections.load(Ordering::Relaxed),
            coalesced_supersedes: self.coalesced_supersedes.load(Ordering::Relaxed),
            unused_releases: self.unused_releases.load(Ordering::Relaxed),
        }
    }
}

struct QueuedWaiter {
    id: u64,
    coalesce_key: Option<String>,
    route_kind: String,
}

struct BucketState {
    next_waiter_id: u64,
    /// Authoritative in-memory bucket when persistence is disabled.
    memory_bucket: PersistedBucket,
    immediate_waiters: VecDeque<QueuedWaiter>,
    background_waiters: VecDeque<QueuedWaiter>,
    superseded_waiters: HashSet<u64>,
}

impl BucketState {
    fn new() -> Self {
        Self {
            next_waiter_id: 1,
            memory_bucket: PersistedBucket::default(),
            immediate_waiters: VecDeque::new(),
            background_waiters: VecDeque::new(),
            superseded_waiters: HashSet::new(),
        }
    }

    fn alloc_waiter(
        &mut self,
        priority: CloudHttpPriority,
        coalesce_key: Option<&str>,
        route_kind: String,
        max_queued_immediate: usize,
        max_queued_background: usize,
    ) -> Result<(u64, bool), CloudHttpAcquireError> {
        let id = self.next_waiter_id;
        self.next_waiter_id = self.next_waiter_id.wrapping_add(1).max(1);
        let (queue, max_queued) = match priority {
            CloudHttpPriority::Immediate => (&mut self.immediate_waiters, max_queued_immediate),
            CloudHttpPriority::Background => (&mut self.background_waiters, max_queued_background),
        };
        if let Some(key) = coalesce_key {
            if let Some(existing) = queue
                .iter_mut()
                .find(|waiter| waiter.coalesce_key.as_deref() == Some(key))
            {
                let old_id = existing.id;
                existing.id = id;
                self.superseded_waiters.insert(old_id);
                return Ok((id, true));
            }
        }
        if queue.len() >= max_queued {
            // When the regular background line is full, the oldest queued regular
            // call of the same kind gives way; a person's Immediate call never does.
            if priority == CloudHttpPriority::Background {
                if let Some(pos) = queue
                    .iter()
                    .position(|waiter| waiter.route_kind == route_kind)
                {
                    if let Some(evicted) = queue.remove(pos) {
                        self.superseded_waiters.insert(evicted.id);
                    }
                    queue.push_back(QueuedWaiter {
                        id,
                        coalesce_key: coalesce_key.map(str::to_owned),
                        route_kind,
                    });
                    return Ok((id, true));
                }
            }
            return Err(CloudHttpAcquireError::QueueFull);
        }
        queue.push_back(QueuedWaiter {
            id,
            coalesce_key: coalesce_key.map(str::to_owned),
            route_kind,
        });
        Ok((id, false))
    }

    fn take_superseded(&mut self, waiter_id: u64) -> bool {
        self.superseded_waiters.remove(&waiter_id)
    }

    fn remove_waiter(&mut self, waiter_id: u64, priority: CloudHttpPriority) -> bool {
        self.superseded_waiters.remove(&waiter_id);
        let queue = match priority {
            CloudHttpPriority::Immediate => &mut self.immediate_waiters,
            CloudHttpPriority::Background => &mut self.background_waiters,
        };
        if let Some(pos) = queue.iter().position(|waiter| waiter.id == waiter_id) {
            queue.remove(pos);
            true
        } else {
            false
        }
    }

    fn is_head(&self, waiter_id: u64, priority: CloudHttpPriority) -> bool {
        match priority {
            CloudHttpPriority::Immediate => self
                .immediate_waiters
                .front()
                .is_some_and(|w| w.id == waiter_id),
            CloudHttpPriority::Background => {
                self.immediate_waiters.is_empty()
                    && self
                        .background_waiters
                        .front()
                        .is_some_and(|w| w.id == waiter_id)
            }
        }
    }

    fn pop_head(&mut self, priority: CloudHttpPriority) {
        match priority {
            CloudHttpPriority::Immediate => {
                self.immediate_waiters.pop_front();
            }
            CloudHttpPriority::Background => {
                self.background_waiters.pop_front();
            }
        }
    }
}

#[derive(Clone, Copy)]
struct BucketLimits {
    max_per_window: usize,
    background_limit: usize,
    window_ms: u64,
    max_pause_ms: u64,
}

fn evaluate_bucket_admission(
    bucket: &mut PersistedBucket,
    now_ms: u64,
    priority: CloudHttpPriority,
    limits: BucketLimits,
    lease_id: String,
) -> Result<(), Duration> {
    bucket.prune(now_ms, limits.window_ms, limits.max_pause_ms);
    if let Some(until_ms) = bucket.paused_until_ms {
        if now_ms < until_ms {
            return Err(Duration::from_millis(
                until_ms.saturating_sub(now_ms).max(1),
            ));
        }
    }
    let limit = match priority {
        CloudHttpPriority::Immediate => limits.max_per_window,
        CloudHttpPriority::Background => limits.background_limit,
    };
    let used = bucket.used_slots();
    if used < limit {
        bucket.in_flight.push(PersistedInFlightLease {
            lease_id,
            started_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(limits.window_ms),
        });
        return Ok(());
    }
    let wait_ms = bucket
        .next_expiry_ms_for_limit(limit, limits.window_ms)
        .map(|expiry| expiry.saturating_sub(now_ms))
        .unwrap_or(50)
        .max(1);
    Err(Duration::from_millis(wait_ms))
}

#[derive(Clone)]
enum StatePathMode {
    Default,
    Fixed(PathBuf),
    MemoryOnly,
}

impl StatePathMode {
    fn resolve(&self) -> Option<PathBuf> {
        match self {
            Self::Default => default_gate_state_path(),
            Self::Fixed(path) => Some(path.clone()),
            Self::MemoryOnly => None,
        }
    }
}

/// Holds an admitted Cloud HTTP slot while the request is in flight and starts
/// its 60-second sliding-window expiry once the request completes. Call
/// `cancel_unused()` if the request is aborted before sending so no 60-second
/// slot is burned for an unsent request.
pub struct CloudHttpSlotGuard {
    address_key: String,
    lease_id: String,
    state_path: Option<PathBuf>,
    window_ms: u64,
    bucket: Arc<AddressBucket>,
    metrics: Arc<GateMetrics>,
    used: bool,
}

impl CloudHttpSlotGuard {
    /// Releases this slot without counting it as a completed Cloud request.
    /// Use when a pre-acquired slot is abandoned before any HTTP bytes are sent
    /// (for example when a retry budget expires before dispatching).
    pub fn cancel_unused(mut self) {
        self.used = false;
        self.metrics.unused_releases.fetch_add(1, Ordering::Relaxed);
        drop(self);
    }
}

impl Drop for CloudHttpSlotGuard {
    fn drop(&mut self) {
        let now_ms = unix_now_ms();
        let max_pause_ms = MAX_RETRY_AFTER_PAUSE.as_millis() as u64;
        if let Some(path) = self.state_path.take() {
            let address_key = std::mem::take(&mut self.address_key);
            let lease_id = std::mem::take(&mut self.lease_id);
            let window_ms = self.window_ms;
            let used = self.used;
            let bucket = Arc::clone(&self.bucket);
            let release = move || {
                let _ = with_locked_gate_state(&path, now_ms, window_ms, max_pause_ms, |file| {
                    let entry = file.buckets.entry(address_key).or_default();
                    entry.in_flight.retain(|lease| lease.lease_id != lease_id);
                    if used {
                        entry.completed_ms.push(now_ms);
                    }
                    ((), true)
                });
                bucket.wake_all();
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(release);
                return;
            }
            release();
            return;
        }
        {
            let mut state = self
                .bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state
                .memory_bucket
                .in_flight
                .retain(|lease| lease.lease_id != self.lease_id);
            if self.used {
                state.memory_bucket.completed_ms.push(now_ms);
            }
        }
        self.bucket.wake_all();
    }
}

struct AddressBucket {
    state: Mutex<BucketState>,
    blocking_cv: Condvar,
    async_notify: Notify,
}

impl AddressBucket {
    fn new() -> Self {
        Self {
            state: Mutex::new(BucketState::new()),
            blocking_cv: Condvar::new(),
            async_notify: Notify::new(),
        }
    }

    fn wake_all(&self) {
        self.blocking_cv.notify_all();
        self.async_notify.notify_waiters();
    }
}

/// RAII guard for a persisted `in_flight` lease created inside `spawn_blocking`.
/// If the acquiring async future is dropped/cancelled before it accepts the lease
/// into a `CloudHttpSlotGuard`, dropping this guard removes the unclaimed lease
/// immediately rather than waiting for its 60 s expiry.
struct PendingPersistedLease {
    path: PathBuf,
    address_key: String,
    lease_id: String,
    window_ms: u64,
    max_pause_ms: u64,
    bucket: Arc<AddressBucket>,
    armed: bool,
}

impl PendingPersistedLease {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingPersistedLease {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let path = self.path.clone();
        let address_key = self.address_key.clone();
        let lease_id = self.lease_id.clone();
        let window_ms = self.window_ms;
        let max_pause_ms = self.max_pause_ms;
        let bucket = Arc::clone(&self.bucket);
        let release = move || {
            let _ = with_locked_gate_state(&path, unix_now_ms(), window_ms, max_pause_ms, |file| {
                if let Some(entry) = file.buckets.get_mut(&address_key) {
                    entry.in_flight.retain(|lease| lease.lease_id != lease_id);
                }
                ((), true)
            });
            bucket.wake_all();
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(release);
        } else {
            release();
        }
    }
}

/// Removes a waiter if its future or thread exits early so cancelled callers
/// never stall other waiters behind them.
struct WaiterGuard {
    bucket: Arc<AddressBucket>,
    waiter_id: u64,
    priority: CloudHttpPriority,
    armed: bool,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = self
            .bucket
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let removed = state.remove_waiter(self.waiter_id, self.priority);
        drop(state);
        if removed {
            self.bucket.wake_all();
        }
    }
}

static LEASE_SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn next_lease_id() -> String {
    let seq = LEASE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

/// Per-Cloud-address request rate limiter and shared `429 Retry-After` pause gate.
pub struct CloudHttpGate {
    max_per_window: usize,
    background_limit: usize,
    window: Duration,
    max_queued_immediate: usize,
    max_queued_background: usize,
    state_path_mode: StatePathMode,
    buckets: Mutex<HashMap<String, Arc<AddressBucket>>>,
    metrics: Arc<GateMetrics>,
}

impl CloudHttpGate {
    pub fn new() -> Self {
        Self::build(
            CLOUD_HTTP_REQUESTS_PER_MINUTE,
            CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE,
            CLOUD_HTTP_WINDOW,
            CLOUD_HTTP_MAX_QUEUED_IMMEDIATE,
            CLOUD_HTTP_MAX_QUEUED_BACKGROUND,
            StatePathMode::Default,
        )
    }

    pub fn with_limits(max_per_window: usize, reserved_immediate: usize, window: Duration) -> Self {
        Self::build(
            max_per_window,
            reserved_immediate,
            window,
            CLOUD_HTTP_MAX_QUEUED_IMMEDIATE,
            CLOUD_HTTP_MAX_QUEUED_BACKGROUND,
            StatePathMode::MemoryOnly,
        )
    }

    pub fn with_limits_and_queue_bounds(
        max_per_window: usize,
        reserved_immediate: usize,
        window: Duration,
        max_queued_immediate: usize,
        max_queued_background: usize,
    ) -> Self {
        Self::build(
            max_per_window,
            reserved_immediate,
            window,
            max_queued_immediate,
            max_queued_background,
            StatePathMode::MemoryOnly,
        )
    }

    pub fn with_limits_and_state_path(
        max_per_window: usize,
        reserved_immediate: usize,
        window: Duration,
        state_path: PathBuf,
    ) -> Self {
        Self::build(
            max_per_window,
            reserved_immediate,
            window,
            CLOUD_HTTP_MAX_QUEUED_IMMEDIATE,
            CLOUD_HTTP_MAX_QUEUED_BACKGROUND,
            StatePathMode::Fixed(state_path),
        )
    }

    fn build(
        max_per_window: usize,
        reserved_immediate: usize,
        window: Duration,
        max_queued_immediate: usize,
        max_queued_background: usize,
        state_path_mode: StatePathMode,
    ) -> Self {
        let max_per_window = max_per_window.max(1);
        let reserved = reserved_immediate.min(max_per_window.saturating_sub(1));
        Self {
            max_per_window,
            background_limit: max_per_window.saturating_sub(reserved),
            window,
            max_queued_immediate: max_queued_immediate.max(1),
            max_queued_background: max_queued_background.max(1),
            state_path_mode,
            buckets: Mutex::new(HashMap::new()),
            metrics: Arc::new(GateMetrics::default()),
        }
    }

    fn bucket(&self, address_key: &str) -> Arc<AddressBucket> {
        let mut guard = self
            .buckets
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Arc::clone(
            guard
                .entry(address_key.to_string())
                .or_insert_with(|| Arc::new(AddressBucket::new())),
        )
    }

    fn window_ms(&self) -> u64 {
        self.window.as_millis().max(1).min(u128::from(u64::MAX)) as u64
    }

    fn record_admission(&self, priority: CloudHttpPriority, waited: Duration) {
        self.metrics.total_admitted.fetch_add(1, Ordering::Relaxed);
        match priority {
            CloudHttpPriority::Immediate => {
                self.metrics
                    .immediate_admitted
                    .fetch_add(1, Ordering::Relaxed);
            }
            CloudHttpPriority::Background => {
                self.metrics
                    .background_admitted
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        if waited >= Duration::from_millis(1) {
            self.metrics.waited_requests.fetch_add(1, Ordering::Relaxed);
            self.metrics
                .total_wait_ms
                .fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
        }
    }

    fn try_admit_locked(
        &self,
        address_key: &str,
        state_path: Option<&PathBuf>,
        state: &mut BucketState,
        waiter_id: u64,
        priority: CloudHttpPriority,
    ) -> Result<Result<String, Duration>, CloudHttpAcquireError> {
        if state.take_superseded(waiter_id) {
            return Err(CloudHttpAcquireError::Superseded);
        }
        if !state.is_head(waiter_id, priority) {
            return Ok(Err(Duration::from_millis(50)));
        }
        let now_ms = unix_now_ms();
        let window_ms = self.window_ms();
        let max_pause_ms = MAX_RETRY_AFTER_PAUSE.as_millis() as u64;
        let limits = BucketLimits {
            max_per_window: self.max_per_window,
            background_limit: self.background_limit,
            window_ms,
            max_pause_ms,
        };
        let lease_id = next_lease_id();
        let outcome = if let Some(path) = state_path {
            match with_locked_gate_state(path, now_ms, window_ms, max_pause_ms, |file| {
                let entry = file.buckets.entry(address_key.to_string()).or_default();
                match evaluate_bucket_admission(entry, now_ms, priority, limits, lease_id.clone()) {
                    Ok(()) => (Ok(()), true),
                    Err(wait) => (Err(wait), false),
                }
            }) {
                Ok(res) => res,
                Err(_) => evaluate_bucket_admission(
                    &mut state.memory_bucket,
                    now_ms,
                    priority,
                    limits,
                    lease_id.clone(),
                ),
            }
        } else {
            evaluate_bucket_admission(
                &mut state.memory_bucket,
                now_ms,
                priority,
                limits,
                lease_id.clone(),
            )
        };
        match outcome {
            Ok(()) => {
                state.pop_head(priority);
                Ok(Ok(lease_id))
            }
            Err(wait_dur) => Ok(Err(wait_dur)),
        }
    }

    /// Async admission that keeps persisted gate-file flock I/O off Tokio worker threads.
    async fn try_admit_async(
        &self,
        address_key: &str,
        state_path: Option<&PathBuf>,
        bucket: &Arc<AddressBucket>,
        waiter_id: u64,
        priority: CloudHttpPriority,
    ) -> Result<Result<String, Duration>, CloudHttpAcquireError> {
        let Some(path) = state_path else {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            return self.try_admit_locked(address_key, None, &mut state, waiter_id, priority);
        };
        {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.take_superseded(waiter_id) {
                return Err(CloudHttpAcquireError::Superseded);
            }
            if !state.is_head(waiter_id, priority) {
                return Ok(Err(Duration::from_millis(50)));
            }
        }
        let now_ms = unix_now_ms();
        let window_ms = self.window_ms();
        let max_pause_ms = MAX_RETRY_AFTER_PAUSE.as_millis() as u64;
        let limits = BucketLimits {
            max_per_window: self.max_per_window,
            background_limit: self.background_limit,
            window_ms,
            max_pause_ms,
        };
        let lease_id = next_lease_id();
        let path_owned = path.clone();
        let address_owned = address_key.to_string();
        let lease_for_file = lease_id.clone();
        let bucket_for_lease = Arc::clone(bucket);
        let mut file_result = tokio::task::spawn_blocking(move || {
            with_locked_gate_state(&path_owned, now_ms, window_ms, max_pause_ms, |file| {
                let entry = file.buckets.entry(address_owned.clone()).or_default();
                match evaluate_bucket_admission(
                    entry,
                    now_ms,
                    priority,
                    limits,
                    lease_for_file.clone(),
                ) {
                    Ok(()) => (
                        Ok(PendingPersistedLease {
                            path: path_owned.clone(),
                            address_key: address_owned.clone(),
                            lease_id: lease_for_file,
                            window_ms,
                            max_pause_ms,
                            bucket: bucket_for_lease,
                            armed: true,
                        }),
                        true,
                    ),
                    Err(wait) => (Err(wait), false),
                }
            })
        })
        .await
        .ok()
        .and_then(Result::ok);

        let post_lock = {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.take_superseded(waiter_id) {
                Err(true)
            } else if !state.is_head(waiter_id, priority) {
                Err(false)
            } else {
                let outcome = match file_result.as_mut() {
                    Some(Ok(pending)) => {
                        pending.disarm();
                        Ok(())
                    }
                    Some(Err(wait)) => Err(*wait),
                    None => evaluate_bucket_admission(
                        &mut state.memory_bucket,
                        now_ms,
                        priority,
                        limits,
                        lease_id.clone(),
                    ),
                };
                Ok(match outcome {
                    Ok(()) => {
                        state.pop_head(priority);
                        Ok(lease_id.clone())
                    }
                    Err(wait_dur) => Err(wait_dur),
                })
            }
        };
        match post_lock {
            Ok(admitted) => Ok(admitted),
            Err(was_superseded) => {
                // Dropping `file_result` here runs `PendingPersistedLease::drop` if armed.
                drop(file_result);
                if was_superseded {
                    Err(CloudHttpAcquireError::Superseded)
                } else {
                    Ok(Err(Duration::from_millis(50)))
                }
            }
        }
    }

    /// Waits asynchronously until a slot is available for `url_or_api_url` without
    /// holding any OS blocking thread.
    pub async fn acquire(
        &self,
        url_or_api_url: &str,
        priority: CloudHttpPriority,
    ) -> Result<CloudHttpSlotGuard, CloudHttpAcquireError> {
        self.acquire_with_options(url_or_api_url, priority, None, None)
            .await
    }

    /// Waits asynchronously with optional periodic coalescing and optional deadline.
    pub async fn acquire_with_options(
        &self,
        url_or_api_url: &str,
        priority: CloudHttpPriority,
        coalesce_key: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<CloudHttpSlotGuard, CloudHttpAcquireError> {
        let started = Instant::now();
        let address_key = cloud_address_key(url_or_api_url);
        let route_kind = cloud_route_key(url_or_api_url);
        let state_path = self.state_path_mode.resolve();
        let bucket = self.bucket(&address_key);
        let (waiter_id, superseded_old) = {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let (id, superseded_old) = match state.alloc_waiter(
                priority,
                coalesce_key,
                route_kind,
                self.max_queued_immediate,
                self.max_queued_background,
            ) {
                Ok(allocated) => allocated,
                Err(error) => {
                    if error == CloudHttpAcquireError::QueueFull {
                        self.metrics
                            .queue_full_rejections
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    return Err(error);
                }
            };
            if superseded_old {
                self.metrics
                    .coalesced_supersedes
                    .fetch_add(1, Ordering::Relaxed);
            }
            (id, superseded_old)
        };
        if superseded_old {
            bucket.wake_all();
        }
        let mut guard = WaiterGuard {
            bucket: Arc::clone(&bucket),
            waiter_id,
            priority,
            armed: true,
        };
        loop {
            let notified = bucket.async_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let wait_dur = match self
                .try_admit_async(
                    &address_key,
                    state_path.as_ref(),
                    &bucket,
                    waiter_id,
                    priority,
                )
                .await
            {
                Ok(Ok(lease_id)) => {
                    guard.armed = false;
                    bucket.wake_all();
                    self.record_admission(priority, started.elapsed());
                    return Ok(CloudHttpSlotGuard {
                        address_key,
                        lease_id,
                        state_path,
                        window_ms: self.window_ms(),
                        bucket: Arc::clone(&bucket),
                        metrics: Arc::clone(&self.metrics),
                        used: true,
                    });
                }
                Ok(Err(wait_dur)) => wait_dur,
                Err(error) => {
                    guard.armed = false;
                    return Err(error);
                }
            };
            let sleep_dur = if state_path.is_some() {
                wait_dur.min(CROSS_PROCESS_POLL_INTERVAL)
            } else {
                wait_dur
            };
            let bounded_sleep = if let Some(limit) = deadline {
                let remaining = limit.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(CloudHttpAcquireError::TimedOut);
                }
                sleep_dur.min(remaining)
            } else {
                sleep_dur
            };
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(bounded_sleep) => {}
            }
        }
    }

    /// Bounded blocking acquisition for startup-only synchronous paths (such as
    /// `BootstrapCloudClient`). Never blocks past `timeout`.
    pub fn acquire_blocking_with_timeout(
        &self,
        url_or_api_url: &str,
        priority: CloudHttpPriority,
        timeout: Duration,
    ) -> Result<CloudHttpSlotGuard, CloudHttpAcquireError> {
        let started = Instant::now();
        let deadline = started + timeout;
        let address_key = cloud_address_key(url_or_api_url);
        let route_kind = cloud_route_key(url_or_api_url);
        let state_path = self.state_path_mode.resolve();
        let bucket = self.bucket(&address_key);
        let mut state = bucket
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (waiter_id, superseded_old) = match state.alloc_waiter(
            priority,
            None,
            route_kind,
            self.max_queued_immediate,
            self.max_queued_background,
        ) {
            Ok(allocated) => allocated,
            Err(error) => {
                if error == CloudHttpAcquireError::QueueFull {
                    self.metrics
                        .queue_full_rejections
                        .fetch_add(1, Ordering::Relaxed);
                }
                return Err(error);
            }
        };
        if superseded_old {
            self.metrics
                .coalesced_supersedes
                .fetch_add(1, Ordering::Relaxed);
        }
        let mut guard = WaiterGuard {
            bucket: Arc::clone(&bucket),
            waiter_id,
            priority,
            armed: true,
        };
        loop {
            match self.try_admit_locked(
                &address_key,
                state_path.as_ref(),
                &mut state,
                waiter_id,
                priority,
            ) {
                Ok(Ok(lease_id)) => {
                    guard.armed = false;
                    drop(state);
                    bucket.wake_all();
                    self.record_admission(priority, started.elapsed());
                    return Ok(CloudHttpSlotGuard {
                        address_key,
                        lease_id,
                        state_path,
                        window_ms: self.window_ms(),
                        bucket: Arc::clone(&bucket),
                        metrics: Arc::clone(&self.metrics),
                        used: true,
                    });
                }
                Ok(Err(wait_dur)) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        drop(state);
                        return Err(CloudHttpAcquireError::TimedOut);
                    }
                    let step = if state_path.is_some() {
                        wait_dur.min(CROSS_PROCESS_POLL_INTERVAL).min(remaining)
                    } else {
                        wait_dur.min(remaining)
                    };
                    let (next_state, _) = bucket
                        .blocking_cv
                        .wait_timeout(state, step)
                        .unwrap_or_else(|error| error.into_inner());
                    state = next_state;
                }
                Err(error) => {
                    guard.armed = false;
                    return Err(error);
                }
            }
        }
    }

    /// Records a shared pause for `url_or_api_url` after Cloud answers HTTP 429.
    /// Extends an existing pause deadline and never shortens it. Returns the
    /// bounded pause duration parsed from `Retry-After`.
    pub fn record_429_pause(
        &self,
        url_or_api_url: &str,
        retry_after_header: Option<&str>,
    ) -> Duration {
        let pause = parse_retry_after_header(retry_after_header);
        self.record_pause_duration(url_or_api_url, pause);
        pause
    }

    pub fn record_pause_duration(&self, url_or_api_url: &str, pause: Duration) {
        let pause = pause.min(MAX_RETRY_AFTER_PAUSE);
        if pause.is_zero() {
            return;
        }
        let address_key = cloud_address_key(url_or_api_url);
        let state_path = self.state_path_mode.resolve();
        let bucket = self.bucket(&address_key);
        let now_ms = unix_now_ms();
        let window_ms = self.window_ms();
        let max_pause_ms = MAX_RETRY_AFTER_PAUSE.as_millis() as u64;
        let deadline_ms = now_ms.saturating_add(pause.as_millis() as u64);
        let updated = if let Some(ref path) = state_path {
            with_locked_gate_state(path, now_ms, window_ms, max_pause_ms, |file| {
                let entry = file.buckets.entry(address_key.clone()).or_default();
                let changed = match entry.paused_until_ms {
                    Some(existing) if existing >= deadline_ms => false,
                    _ => {
                        entry.paused_until_ms = Some(deadline_ms);
                        true
                    }
                };
                (changed, changed)
            })
            .unwrap_or_else(|_| {
                let mut state = bucket
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match state.memory_bucket.paused_until_ms {
                    Some(existing) if existing >= deadline_ms => false,
                    _ => {
                        state.memory_bucket.paused_until_ms = Some(deadline_ms);
                        true
                    }
                }
            })
        } else {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match state.memory_bucket.paused_until_ms {
                Some(existing) if existing >= deadline_ms => false,
                _ => {
                    state.memory_bucket.paused_until_ms = Some(deadline_ms);
                    true
                }
            }
        };
        if updated {
            self.metrics.pauses_429.fetch_add(1, Ordering::Relaxed);
            bucket.wake_all();
            crate::logging::warn_with_fields(
                "daemon.cloud_http_gate",
                "Cloud answered 429; pausing requests for this Cloud address",
                serde_json::json!({
                    "cloud_address": address_key,
                    "pause_ms": pause.as_millis() as u64,
                }),
            );
        }
    }

    /// Clears active HTTP 429 pauses across all Cloud addresses when the host
    /// moves to a new network path (a new source IP address). Leaves the
    /// per-minute sliding-window counts intact.
    pub fn clear_429_pauses(&self) {
        let now_ms = unix_now_ms();
        let window_ms = self.window_ms();
        let max_pause_ms = MAX_RETRY_AFTER_PAUSE.as_millis() as u64;
        let buckets: Vec<Arc<AddressBucket>> = self
            .buckets
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect();
        for bucket in &buckets {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.memory_bucket.paused_until_ms = None;
            drop(state);
            bucket.wake_all();
        }
        if let Some(path) = self.state_path_mode.resolve() {
            let clear_file = move || {
                let _ = with_locked_gate_state(&path, now_ms, window_ms, max_pause_ms, |file| {
                    let mut changed = false;
                    for bucket in file.buckets.values_mut() {
                        if bucket.paused_until_ms.take().is_some() {
                            changed = true;
                        }
                    }
                    ((), changed)
                });
                for bucket in buckets {
                    bucket.wake_all();
                }
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(clear_file);
            } else {
                clear_file();
            }
        }
    }

    /// Inspects a boxed `ureq` response or status error; if HTTP 429, records
    /// the shared pause and returns `Some(pause)`.
    pub fn observe_boxed_ureq_result(
        &self,
        url_or_api_url: &str,
        result: &Result<ureq::Response, Box<ureq::Error>>,
    ) -> Option<Duration> {
        let retry_after = match result {
            Ok(response) if response.status() == 429 => {
                Some(response.header("Retry-After").map(str::to_owned))
            }
            Err(error) => match error.as_ref() {
                ureq::Error::Status(429, response) => {
                    Some(response.header("Retry-After").map(str::to_owned))
                }
                _ => None,
            },
            _ => None,
        }?;
        Some(self.record_429_pause(url_or_api_url, retry_after.as_deref()))
    }

    /// Inspects a `ureq` response or status error; if HTTP 429, records the
    /// shared pause and returns `Some(pause)`.
    pub fn observe_ureq_result(
        &self,
        url_or_api_url: &str,
        result: &Result<ureq::Response, ureq::Error>,
    ) -> Option<Duration> {
        let retry_after = extract_429_retry_after(result)?;
        Some(self.record_429_pause(url_or_api_url, retry_after.as_deref()))
    }

    pub fn snapshot(&self) -> CloudHttpGateSnapshot {
        self.metrics.snapshot()
    }
}

impl Default for CloudHttpGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Extracts the `Retry-After` header value if `result` represents HTTP 429.
pub fn extract_429_retry_after(
    result: &Result<ureq::Response, ureq::Error>,
) -> Option<Option<String>> {
    match result {
        Ok(response) if response.status() == 429 => {
            Some(response.header("Retry-After").map(str::to_owned))
        }
        Err(ureq::Error::Status(429, response)) => {
            Some(response.header("Retry-After").map(str::to_owned))
        }
        _ => None,
    }
}

static SHARED_CLOUD_HTTP_GATE: OnceLock<CloudHttpGate> = OnceLock::new();

pub fn shared_cloud_http_gate() -> &'static CloudHttpGate {
    SHARED_CLOUD_HTTP_GATE.get_or_init(CloudHttpGate::new)
}

pub async fn acquire_cloud_http_slot(
    url_or_api_url: &str,
    priority: CloudHttpPriority,
) -> Result<CloudHttpSlotGuard, CloudHttpAcquireError> {
    shared_cloud_http_gate()
        .acquire(url_or_api_url, priority)
        .await
}

pub async fn acquire_cloud_http_slot_with_options(
    url_or_api_url: &str,
    priority: CloudHttpPriority,
    coalesce_key: Option<&str>,
    deadline: Option<Instant>,
) -> Result<CloudHttpSlotGuard, CloudHttpAcquireError> {
    shared_cloud_http_gate()
        .acquire_with_options(url_or_api_url, priority, coalesce_key, deadline)
        .await
}

pub fn acquire_cloud_http_slot_blocking_timeout(
    url_or_api_url: &str,
    priority: CloudHttpPriority,
    timeout: Duration,
) -> Result<CloudHttpSlotGuard, CloudHttpAcquireError> {
    shared_cloud_http_gate().acquire_blocking_with_timeout(url_or_api_url, priority, timeout)
}

pub fn observe_cloud_http_result(
    url_or_api_url: &str,
    result: &Result<ureq::Response, ureq::Error>,
) -> Option<Duration> {
    shared_cloud_http_gate().observe_ureq_result(url_or_api_url, result)
}

pub fn observe_boxed_cloud_http_result(
    url_or_api_url: &str,
    result: &Result<ureq::Response, Box<ureq::Error>>,
) -> Option<Duration> {
    shared_cloud_http_gate().observe_boxed_ureq_result(url_or_api_url, result)
}

/// Runs a `ureq` Cloud HTTP call asynchronously through the shared gate,
/// holding no OS blocking thread while waiting for a slot or a shared 429 pause.
/// Both the HTTP body read (`map_response`) and any 429 pause persistence run
/// inside `spawn_blocking` so no unread `ureq::Response` or `flock` I/O ever
/// touches a Tokio worker thread.
pub async fn run_cloud_ureq_with_429_retry<F, M, T>(
    url: &str,
    options: CloudHttpRequestOptions<'_>,
    operation: &'static str,
    send_once: F,
    map_response: M,
) -> Result<T, DaemonError>
where
    F: Fn() -> Result<ureq::Response, Box<ureq::Error>> + Send + Sync + 'static,
    M: Fn(Result<ureq::Response, Box<ureq::Error>>) -> T + Send + Sync + 'static,
    T: Send + 'static,
{
    let send_once = Arc::new(send_once);
    let map_response = Arc::new(map_response);
    let max_429_retries = options.max_429_retries;
    let max_429_retry_wait = options.max_429_retry_wait;
    for attempt in 0..=max_429_retries {
        let slot =
            acquire_cloud_http_slot_with_options(url, options.priority, options.coalesce_key, None)
                .await
                .map_err(|error| error.into_daemon_error(operation))?;
        let send = Arc::clone(&send_once);
        let map = Arc::clone(&map_response);
        let url_owned = url.to_string();
        let can_retry_429 = attempt < max_429_retries;
        let outcome = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let result = send();
            if let Some(pause) = observe_boxed_cloud_http_result(&url_owned, &result) {
                if can_retry_429 && pause <= max_429_retry_wait {
                    return None;
                }
            }
            Some(map(result))
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: error.to_string(),
        })?;
        if let Some(mapped) = outcome {
            return Ok(mapped);
        }
    }
    unreachable!("loop always returns on the final attempt")
}

/// Bounded synchronous variant for startup-only bootstrap calls: acquires slots
/// within `timeout` and retries HTTP 429 while remaining time covers `Retry-After`.
pub fn run_cloud_ureq_blocking_with_429_retry<F>(
    url: &str,
    priority: CloudHttpPriority,
    timeout: Duration,
    operation: &'static str,
    send_once: F,
) -> Result<Result<ureq::Response, Box<ureq::Error>>, DaemonError>
where
    F: Fn(Duration) -> Result<ureq::Response, Box<ureq::Error>>,
{
    let started = Instant::now();
    for attempt in 0..=CLOUD_HTTP_MAX_429_RETRIES {
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(CloudHttpAcquireError::TimedOut.into_daemon_error(operation));
        }
        let slot = acquire_cloud_http_slot_blocking_timeout(url, priority, remaining)
            .map_err(|error| error.into_daemon_error(operation))?;
        let io_budget = timeout.saturating_sub(started.elapsed());
        if io_budget.is_zero() {
            slot.cancel_unused();
            return Err(CloudHttpAcquireError::TimedOut.into_daemon_error(operation));
        }
        let result = send_once(io_budget);
        drop(slot);
        if let Some(pause) = observe_boxed_cloud_http_result(url, &result) {
            let after_pause = timeout.saturating_sub(started.elapsed());
            if attempt < CLOUD_HTTP_MAX_429_RETRIES
                && pause <= CLOUD_HTTP_MAX_429_RETRY_WAIT
                && after_pause > pause + Duration::from_millis(500)
            {
                continue;
            }
        }
        return Ok(result);
    }
    unreachable!("loop always returns on the final attempt")
}

/// `ureq` middleware for callers that already acquired a gate slot before
/// sending: observes HTTP 429 `Retry-After` responses on the shared gate without
/// double-counting the request slot.
#[allow(
    clippy::result_large_err,
    reason = "ureq's middleware signature fixes the error type"
)]
pub fn cloud_http_observer_middleware() -> impl ureq::Middleware {
    |request: ureq::Request, next: ureq::MiddlewareNext| {
        let url = request.url().to_string();
        let result = next.handle(request);
        let _ = observe_cloud_http_result(&url, &result);
        result
    }
}

#[cfg(test)]
mod tests;
