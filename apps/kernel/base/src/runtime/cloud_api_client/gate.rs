// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel-wide shared Cloud HTTP gate: enforces one per-minute request budget per
//! Cloud address, keeps a reserved slice free for immediate reconnect and sign-in
//! requests, and coordinates one shared pause whenever Cloud answers HTTP 429.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::Notify;

/// Shared kernel-wide Cloud HTTP request budget per minute per Cloud address.
pub const CLOUD_HTTP_REQUESTS_PER_MINUTE: usize = 100;
/// Portion of `CLOUD_HTTP_REQUESTS_PER_MINUTE` kept free for immediate reconnect
/// and sign-in calls (presence, relay tokens, sign-in, enrollment, pairing).
pub const CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE: usize = 10;

pub const CLOUD_HTTP_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_429_PAUSE: Duration = Duration::from_secs(5);
const MAX_RETRY_AFTER_PAUSE: Duration = Duration::from_secs(300);

/// Priority class for an outbound Cloud HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudHttpPriority {
    /// Connecting again and signing in (presence, relay tokens, auth/login,
    /// enrollment, bootstrap, pairing, interactive phone sign-in approvals).
    /// May use the full per-minute limit including the reserved slots and wakes
    /// ahead of queued background requests.
    Immediate,
    /// Background and periodic traffic (directory reads, activity heartbeats,
    /// quiescence, context/owner checks, sign-in notice polling, control-plane
    /// polls, discovery-only tokens, Store catalog/package fetches).
    /// Capped at `CLOUD_HTTP_REQUESTS_PER_MINUTE - CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE`.
    Background,
}

/// Classifies a Cloud API path into `Immediate` (connecting again / signing in)
/// or `Background`. Callers with extra context (such as discovery-only relay
/// tokens) may override to `Background`.
pub fn priority_for_cloud_path(path: &str) -> CloudHttpPriority {
    let route = path.split('?').next().unwrap_or(path);
    if route == "/kernels/presence"
        || route == "/relay/token"
        || route == "/clients/pair"
        || route == "/kernels/gateway-client"
        || route == "/v1/kernels/runtime-identity"
        || route.starts_with("/auth/")
        || route.starts_with("/v1/kernels/bootstrap/")
        || route.starts_with("/v1/kernel-enrollment")
        || (route.starts_with("/v1/phone-sign-ins") && route != "/v1/phone-sign-ins/notices")
    {
        CloudHttpPriority::Immediate
    } else {
        CloudHttpPriority::Background
    }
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

/// Lightweight counters exposed for diagnostics and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CloudHttpGateSnapshot {
    pub total_admitted: u64,
    pub immediate_admitted: u64,
    pub background_admitted: u64,
    pub waited_requests: u64,
    pub total_wait_ms: u64,
    pub pauses_429: u64,
}

#[derive(Default)]
struct GateMetrics {
    total_admitted: AtomicU64,
    immediate_admitted: AtomicU64,
    background_admitted: AtomicU64,
    waited_requests: AtomicU64,
    total_wait_ms: AtomicU64,
    pauses_429: AtomicU64,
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
        }
    }
}

struct BucketState {
    next_waiter_id: u64,
    /// Requests currently executing against this Cloud address.
    in_flight: usize,
    /// Completion timestamps of finished requests within the current sliding window.
    /// Starting each slot's window on completion guarantees the remote server's
    /// sliding window never sees > `max_per_window` requests due to transit jitter.
    completed: VecDeque<Instant>,
    paused_until: Option<Instant>,
    immediate_waiters: VecDeque<u64>,
    background_waiters: VecDeque<u64>,
}

impl BucketState {
    fn new() -> Self {
        Self {
            next_waiter_id: 1,
            in_flight: 0,
            completed: VecDeque::new(),
            paused_until: None,
            immediate_waiters: VecDeque::new(),
            background_waiters: VecDeque::new(),
        }
    }

    fn alloc_waiter(&mut self, priority: CloudHttpPriority) -> u64 {
        let id = self.next_waiter_id;
        self.next_waiter_id = self.next_waiter_id.wrapping_add(1).max(1);
        match priority {
            CloudHttpPriority::Immediate => self.immediate_waiters.push_back(id),
            CloudHttpPriority::Background => self.background_waiters.push_back(id),
        }
        id
    }

    fn remove_waiter(&mut self, waiter_id: u64, priority: CloudHttpPriority) -> bool {
        let queue = match priority {
            CloudHttpPriority::Immediate => &mut self.immediate_waiters,
            CloudHttpPriority::Background => &mut self.background_waiters,
        };
        if let Some(pos) = queue.iter().position(|id| *id == waiter_id) {
            queue.remove(pos);
            true
        } else {
            false
        }
    }

    fn prune(&mut self, now: Instant, window: Duration) {
        while let Some(&oldest) = self.completed.front() {
            if now.saturating_duration_since(oldest) >= window {
                self.completed.pop_front();
            } else {
                break;
            }
        }
        if self.paused_until.is_some_and(|until| now >= until) {
            self.paused_until = None;
        }
    }

    /// Attempts to admit `waiter_id` at `now`. Returns `Ok(())` once admitted
    /// (removing `waiter_id` from its queue and reserving an `in_flight` slot),
    /// or `Err(wait_duration)` indicating when the waiter should re-check.
    fn try_admit(
        &mut self,
        now: Instant,
        waiter_id: u64,
        priority: CloudHttpPriority,
        max_per_window: usize,
        background_limit: usize,
        window: Duration,
    ) -> Result<(), Duration> {
        self.prune(now, window);
        if let Some(until) = self.paused_until {
            if now < until {
                return Err(until.saturating_duration_since(now));
            }
        }
        let used = self.in_flight.saturating_add(self.completed.len());
        match priority {
            CloudHttpPriority::Immediate => {
                let is_head = self.immediate_waiters.front() == Some(&waiter_id);
                if is_head && used < max_per_window {
                    self.immediate_waiters.pop_front();
                    self.in_flight += 1;
                    return Ok(());
                }
                let next_free = self
                    .completed
                    .front()
                    .map(|oldest| (*oldest + window).saturating_duration_since(now))
                    .unwrap_or(Duration::from_millis(50));
                Err(next_free.max(Duration::from_millis(1)))
            }
            CloudHttpPriority::Background => {
                let is_head = self.immediate_waiters.is_empty()
                    && self.background_waiters.front() == Some(&waiter_id);
                if is_head && used < background_limit {
                    self.background_waiters.pop_front();
                    self.in_flight += 1;
                    return Ok(());
                }
                let next_free = if used >= background_limit && background_limit > 0 {
                    // Wait until enough older completed timestamps expire to drop `used` below `background_limit`.
                    let expire_index = used - background_limit;
                    self.completed
                        .get(expire_index)
                        .map(|ts| (*ts + window).saturating_duration_since(now))
                        .unwrap_or(Duration::from_millis(50))
                } else {
                    // Behind an Immediate waiter or another head Background waiter:
                    // wait on notification, with a bounded fallback wake.
                    self.completed
                        .front()
                        .map(|oldest| (*oldest + window).saturating_duration_since(now))
                        .unwrap_or(Duration::from_millis(50))
                };
                Err(next_free.max(Duration::from_millis(1)))
            }
        }
    }
}

/// Holds an admitted Cloud HTTP slot while the request is in flight and starts
/// its 60-second sliding-window expiry once the request completes.
pub struct CloudHttpSlotGuard {
    bucket: Arc<AddressBucket>,
}

impl Drop for CloudHttpSlotGuard {
    fn drop(&mut self) {
        let mut state = self
            .bucket
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.in_flight = state.in_flight.saturating_sub(1);
        state.completed.push_back(Instant::now());
        drop(state);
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

/// Per-Cloud-address request rate limiter and shared `429 Retry-After` pause gate.
pub struct CloudHttpGate {
    max_per_window: usize,
    background_limit: usize,
    window: Duration,
    buckets: Mutex<HashMap<String, Arc<AddressBucket>>>,
    metrics: GateMetrics,
}

impl CloudHttpGate {
    pub fn new() -> Self {
        Self::with_limits(
            CLOUD_HTTP_REQUESTS_PER_MINUTE,
            CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE,
            CLOUD_HTTP_WINDOW,
        )
    }

    pub fn with_limits(max_per_window: usize, reserved_immediate: usize, window: Duration) -> Self {
        let max_per_window = max_per_window.max(1);
        let reserved = reserved_immediate.min(max_per_window.saturating_sub(1));
        Self {
            max_per_window,
            background_limit: max_per_window.saturating_sub(reserved),
            window,
            buckets: Mutex::new(HashMap::new()),
            metrics: GateMetrics::default(),
        }
    }

    fn bucket(&self, url_or_api_url: &str) -> Arc<AddressBucket> {
        let key = cloud_address_key(url_or_api_url);
        let mut guard = self
            .buckets
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Arc::clone(
            guard
                .entry(key)
                .or_insert_with(|| Arc::new(AddressBucket::new())),
        )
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

    /// Waits asynchronously until a slot is available for `url_or_api_url` without
    /// holding any blocking thread. Drop the returned guard once the HTTP request finishes.
    pub async fn acquire(
        &self,
        url_or_api_url: &str,
        priority: CloudHttpPriority,
    ) -> CloudHttpSlotGuard {
        let started = Instant::now();
        let bucket = self.bucket(url_or_api_url);
        let waiter_id = {
            let mut state = bucket
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let id = state.alloc_waiter(priority);
            if state
                .try_admit(
                    started,
                    id,
                    priority,
                    self.max_per_window,
                    self.background_limit,
                    self.window,
                )
                .is_ok()
            {
                drop(state);
                bucket.wake_all();
                self.record_admission(priority, Duration::ZERO);
                return CloudHttpSlotGuard { bucket };
            }
            id
        };
        let mut guard = WaiterGuard {
            bucket: Arc::clone(&bucket),
            waiter_id,
            priority,
            armed: true,
        };
        loop {
            let notified = bucket.async_notify.notified();
            tokio::pin!(notified);
            // Register interest before checking state so no wake can be missed.
            notified.as_mut().enable();
            let wait_dur = {
                let mut state = bucket
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match state.try_admit(
                    Instant::now(),
                    waiter_id,
                    priority,
                    self.max_per_window,
                    self.background_limit,
                    self.window,
                ) {
                    Ok(()) => {
                        guard.armed = false;
                        drop(state);
                        bucket.wake_all();
                        self.record_admission(priority, started.elapsed());
                        return CloudHttpSlotGuard {
                            bucket: Arc::clone(&bucket),
                        };
                    }
                    Err(wait_dur) => wait_dur,
                }
            };
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep(wait_dur) => {}
            }
        }
    }

    /// Waits on the current thread until a slot is available for `url_or_api_url`.
    /// Drop the returned guard once the HTTP request finishes.
    pub fn acquire_blocking(
        &self,
        url_or_api_url: &str,
        priority: CloudHttpPriority,
    ) -> CloudHttpSlotGuard {
        let started = Instant::now();
        let bucket = self.bucket(url_or_api_url);
        let mut state = bucket
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let waiter_id = state.alloc_waiter(priority);
        let mut guard = WaiterGuard {
            bucket: Arc::clone(&bucket),
            waiter_id,
            priority,
            armed: true,
        };
        loop {
            match state.try_admit(
                Instant::now(),
                waiter_id,
                priority,
                self.max_per_window,
                self.background_limit,
                self.window,
            ) {
                Ok(()) => {
                    guard.armed = false;
                    drop(state);
                    bucket.wake_all();
                    self.record_admission(priority, started.elapsed());
                    return CloudHttpSlotGuard {
                        bucket: Arc::clone(&bucket),
                    };
                }
                Err(wait_dur) => {
                    let (next_state, _) = bucket
                        .blocking_cv
                        .wait_timeout(state, wait_dur)
                        .unwrap_or_else(|error| error.into_inner());
                    state = next_state;
                }
            }
        }
    }

    /// Records a shared pause for `url_or_api_url` after Cloud answers HTTP 429.
    /// Extends an existing pause deadline and never shortens it.
    pub fn record_429_pause(&self, url_or_api_url: &str, retry_after_header: Option<&str>) {
        let pause = parse_retry_after_header(retry_after_header);
        self.record_pause_duration(url_or_api_url, pause);
    }

    pub fn record_pause_duration(&self, url_or_api_url: &str, pause: Duration) {
        let pause = pause.min(MAX_RETRY_AFTER_PAUSE);
        if pause.is_zero() {
            return;
        }
        let key = cloud_address_key(url_or_api_url);
        let bucket = self.bucket(url_or_api_url);
        let deadline = Instant::now() + pause;
        let mut state = bucket
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let updated = match state.paused_until {
            Some(existing) if existing >= deadline => false,
            _ => {
                state.paused_until = Some(deadline);
                true
            }
        };
        drop(state);
        self.metrics.pauses_429.fetch_add(1, Ordering::Relaxed);
        if updated {
            bucket.wake_all();
            crate::logging::warn_with_fields(
                "daemon.cloud_http_gate",
                "Cloud answered 429; pausing requests for this Cloud address",
                serde_json::json!({
                    "cloud_address": key,
                    "pause_ms": pause.as_millis() as u64,
                }),
            );
        }
    }

    /// Inspects a `ureq` response or status error and triggers the shared pause on HTTP 429.
    pub fn observe_ureq_result(
        &self,
        url_or_api_url: &str,
        result: &Result<ureq::Response, ureq::Error>,
    ) {
        match result {
            Ok(response) if response.status() == 429 => {
                self.record_429_pause(url_or_api_url, response.header("Retry-After"));
            }
            Err(ureq::Error::Status(429, response)) => {
                self.record_429_pause(url_or_api_url, response.header("Retry-After"));
            }
            _ => {}
        }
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

static SHARED_CLOUD_HTTP_GATE: OnceLock<CloudHttpGate> = OnceLock::new();

pub fn shared_cloud_http_gate() -> &'static CloudHttpGate {
    SHARED_CLOUD_HTTP_GATE.get_or_init(CloudHttpGate::new)
}

pub async fn acquire_cloud_http_slot(
    url_or_api_url: &str,
    priority: CloudHttpPriority,
) -> CloudHttpSlotGuard {
    shared_cloud_http_gate()
        .acquire(url_or_api_url, priority)
        .await
}

pub fn acquire_cloud_http_slot_blocking(
    url_or_api_url: &str,
    priority: CloudHttpPriority,
) -> CloudHttpSlotGuard {
    shared_cloud_http_gate().acquire_blocking(url_or_api_url, priority)
}

pub fn observe_cloud_http_result(
    url_or_api_url: &str,
    result: &Result<ureq::Response, ureq::Error>,
) {
    shared_cloud_http_gate().observe_ureq_result(url_or_api_url, result);
}

/// `ureq` middleware for callers that already acquired a gate slot asynchronously
/// before entering `spawn_blocking`: observes HTTP 429 `Retry-After` responses on
/// the shared gate without double-counting the request slot.
#[allow(
    clippy::result_large_err,
    reason = "ureq's middleware signature fixes the error type"
)]
pub fn cloud_http_observer_middleware() -> impl ureq::Middleware {
    |request: ureq::Request, next: ureq::MiddlewareNext| {
        let url = request.url().to_string();
        let result = next.handle(request);
        observe_cloud_http_result(&url, &result);
        result
    }
}

/// `ureq` middleware for synchronous callers: acquires a slot on the shared
/// kernel-wide Cloud HTTP gate before sending and records any HTTP 429 pause.
#[allow(
    clippy::result_large_err,
    reason = "ureq's middleware signature fixes the error type"
)]
pub fn cloud_http_gate_middleware(priority: CloudHttpPriority) -> impl ureq::Middleware {
    move |request: ureq::Request, next: ureq::MiddlewareNext| {
        let url = request.url().to_string();
        let _slot = acquire_cloud_http_slot_blocking(&url, priority);
        let result = next.handle(request);
        observe_cloud_http_result(&url, &result);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn named_constants_match_row2606_budget() {
        assert_eq!(CLOUD_HTTP_REQUESTS_PER_MINUTE, 100);
        assert_eq!(CLOUD_HTTP_RESERVED_RECONNECT_REQUESTS_PER_MINUTE, 10);
        assert_eq!(CLOUD_HTTP_WINDOW, Duration::from_secs(60));
    }

    #[test]
    fn cloud_address_key_groups_all_paths_on_same_origin_and_isolates_others() {
        assert_eq!(
            cloud_address_key("https://Cloud.Chariox.AI:443/v1/kernels/activity?x=1"),
            "https://cloud.chariox.ai"
        );
        assert_eq!(
            cloud_address_key("https://cloud.chariox.ai/kernels/presence"),
            "https://cloud.chariox.ai"
        );
        assert_ne!(
            cloud_address_key("http://127.0.0.1:41001/a"),
            cloud_address_key("http://127.0.0.1:41002/a")
        );
    }

    #[test]
    fn priority_classifier_reserves_reconnect_and_sign_in_and_keeps_background_separate() {
        for immediate in [
            "/kernels/presence",
            "/relay/token",
            "/auth/device/start",
            "/auth/device/poll",
            "/auth/logout",
            "/v1/kernels/bootstrap/exchange",
            "/v1/kernels/bootstrap/confirm",
            "/v1/kernels/runtime-identity",
            "/v1/kernel-enrollment/waiting",
            "/v1/kernel-enrollment-tickets",
            "/clients/pair",
            "/kernels/gateway-client",
            "/v1/phone-sign-ins",
            "/v1/phone-sign-ins/code?userCode=ABCD",
        ] {
            assert_eq!(
                priority_for_cloud_path(immediate),
                CloudHttpPriority::Immediate,
                "{immediate} must be Immediate"
            );
        }
        for background in [
            "/relay/targets?accountId=a&realmId=r",
            "/v1/kernels/activity",
            "/v1/kernels/quiescence/heartbeat",
            "/v1/kernels/context/peers",
            "/control-plane",
            "/v1/phone-sign-ins/notices",
            "/store/catalog",
        ] {
            assert_eq!(
                priority_for_cloud_path(background),
                CloudHttpPriority::Background,
                "{background} must be Background"
            );
        }
    }

    #[test]
    fn retry_after_parses_delta_seconds_and_http_date_and_caps() {
        assert_eq!(parse_retry_after_header(Some("7")), Duration::from_secs(7));
        assert_eq!(
            parse_retry_after_header(Some("999999")),
            MAX_RETRY_AFTER_PAUSE
        );
        assert_eq!(parse_retry_after_header(None), DEFAULT_429_PAUSE);
        let future = (Utc::now() + chrono::Duration::seconds(12)).to_rfc2822();
        let parsed = parse_retry_after_header(Some(&future));
        assert!(
            parsed >= Duration::from_secs(9) && parsed <= Duration::from_secs(13),
            "expected ~12s from RFC2822 date {future}, got {parsed:?}"
        );
    }

    #[tokio::test]
    async fn row2606_many_rooms_share_limit_wait_without_loss_and_never_block_reconnect() {
        // Scaled window (20/window, 2 reserved => 18 background/window, 250ms window)
        // exercises multiple window rollovers deterministically in <1.5s.
        let gate = Arc::new(CloudHttpGate::with_limits(
            20,
            2,
            Duration::from_millis(250),
        ));
        let cloud = "https://cloud-many-rooms.test";
        let bg_completed = Arc::new(AtomicUsize::new(0));
        let mut room_tasks = Vec::new();

        // 25 independent Rooms each issuing 2 background Cloud requests = 50 total (> 18/window).
        for room_idx in 0..25 {
            let gate = Arc::clone(&gate);
            let completed = Arc::clone(&bg_completed);
            room_tasks.push(tokio::spawn(async move {
                let paths = ["/v1/kernels/activity", "/relay/targets"];
                for path in paths {
                    let url = format!("{cloud}{path}?room={room_idx}");
                    gate.acquire(&url, CloudHttpPriority::Background).await;
                    completed.fetch_add(1, Ordering::SeqCst);
                }
            }));
        }

        // Wait until the first window's background budget (18) is saturated and Rooms are queued.
        tokio::time::sleep(Duration::from_millis(40)).await;
        let during_first_window = bg_completed.load(Ordering::SeqCst);
        assert_eq!(
            during_first_window, 18,
            "25 Rooms must share the single 18-request background budget per window"
        );

        // Two Immediate reconnect requests must proceed at once via the 2 reserved slots
        // without waiting behind the 32 queued Room requests.
        let imm_started = Instant::now();
        gate.acquire(
            &format!("{cloud}/kernels/presence"),
            CloudHttpPriority::Immediate,
        )
        .await;
        gate.acquire(
            &format!("{cloud}/relay/token"),
            CloudHttpPriority::Immediate,
        )
        .await;
        assert!(
            imm_started.elapsed() < Duration::from_millis(120),
            "Immediate reconnect calls waited {:?} behind queued Rooms",
            imm_started.elapsed()
        );

        // Every single one of the 50 Room requests must eventually run (zero lost).
        for task in room_tasks {
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("queued Room request did not starve")
                .unwrap();
        }
        assert_eq!(bg_completed.load(Ordering::SeqCst), 50);
        let snap = gate.snapshot();
        assert_eq!(snap.total_admitted, 52);
        assert_eq!(snap.immediate_admitted, 2);
        assert_eq!(snap.background_admitted, 50);
        assert!(snap.waited_requests >= 32);
    }

    #[tokio::test]
    async fn row2606_runaway_background_caller_never_starves_signin_or_reconnect_and_respects_429()
    {
        let gate = Arc::new(CloudHttpGate::with_limits(
            10,
            2,
            Duration::from_millis(300),
        ));
        let cloud_a = "https://cloud-a.test";
        let cloud_b = "https://cloud-b.test";
        let bg_admitted = Arc::new(AtomicUsize::new(0));

        // Run-away background caller hammering 40 concurrent requests at Cloud A.
        let mut runaway = Vec::new();
        for _ in 0..40 {
            let gate = Arc::clone(&gate);
            let bg = Arc::clone(&bg_admitted);
            runaway.push(tokio::spawn(async move {
                gate.acquire(
                    &format!("{cloud_a}/v1/kernels/activity"),
                    CloudHttpPriority::Background,
                )
                .await;
                bg.fetch_add(1, Ordering::SeqCst);
            }));
        }

        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            bg_admitted.load(Ordering::SeqCst),
            8,
            "run-away background caller must stop at 10 - 2 = 8 slots per window"
        );

        // Sign-in and reconnect calls jump straight ahead of the 32 queued run-away callers.
        let imm_start = Instant::now();
        gate.acquire(
            &format!("{cloud_a}/auth/device/poll"),
            CloudHttpPriority::Immediate,
        )
        .await;
        gate.acquire(
            &format!("{cloud_a}/kernels/presence"),
            CloudHttpPriority::Immediate,
        )
        .await;
        assert!(
            imm_start.elapsed() < Duration::from_millis(100),
            "Immediate calls must never wait behind run-away background traffic"
        );

        // A 429 pause on Cloud A pauses everyone on Cloud A, never shortens on a smaller 429,
        // and never blocks Cloud B.
        gate.record_pause_duration(cloud_a, Duration::from_millis(400));
        gate.record_pause_duration(cloud_a, Duration::from_millis(50));
        let b_start = Instant::now();
        gate.acquire(
            &format!("{cloud_b}/control-plane"),
            CloudHttpPriority::Background,
        )
        .await;
        assert!(
            b_start.elapsed() < Duration::from_millis(50),
            "pause on Cloud A must never slow Cloud B"
        );

        let a_after_429 = Instant::now();
        gate.acquire(
            &format!("{cloud_a}/kernels/presence"),
            CloudHttpPriority::Immediate,
        )
        .await;
        assert!(
            a_after_429.elapsed() >= Duration::from_millis(350),
            "Immediate call on Cloud A resumed too early ({:?}) during 400ms 429 pause",
            a_after_429.elapsed()
        );

        // Dropping half the queued run-away tasks must not wedge the remaining ones.
        for handle in runaway.drain(..20) {
            handle.abort();
        }
        for handle in runaway {
            tokio::time::timeout(Duration::from_secs(5), handle)
                .await
                .expect("remaining queued requests must not wedge after cancellations")
                .unwrap();
        }
    }

    #[tokio::test]
    async fn row2606_in_flight_slot_starts_window_on_completion_so_server_peak_never_exceeds_limit()
    {
        let gate = Arc::new(CloudHttpGate::with_limits(4, 1, Duration::from_millis(200)));
        let cloud = "https://cloud-inflight.test";
        // Hold 3 background slots in flight for 120ms before completing them.
        let s1 = gate.acquire(cloud, CloudHttpPriority::Background).await;
        let s2 = gate.acquire(cloud, CloudHttpPriority::Background).await;
        let s3 = gate.acquire(cloud, CloudHttpPriority::Background).await;

        let fourth_gate = Arc::clone(&gate);
        let fourth = tokio::spawn(async move {
            let _s4 = fourth_gate
                .acquire(cloud, CloudHttpPriority::Background)
                .await;
            Instant::now()
        });

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            !fourth.is_finished(),
            "4th background request must wait while 3 slots are still in flight"
        );
        let completed_at = Instant::now();
        drop(s1);
        drop(s2);
        drop(s3);

        let admitted_at = tokio::time::timeout(Duration::from_secs(2), fourth)
            .await
            .expect("4th request must proceed after window elapses")
            .unwrap();
        assert!(
            admitted_at.saturating_duration_since(completed_at) >= Duration::from_millis(180),
            "sliding window must count from request completion, not early admission (elapsed {:?})",
            admitted_at.saturating_duration_since(completed_at)
        );
    }
}
