//! Host-wide L17 predecessor App Tab cutover barrier orchestration.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::KernelRuntimeState;
use crate::error::DaemonError;
use crate::local::{AppTabCutoverBarrierAction, LocalDaemonResponse};
use crate::runtime::browser_controller_app_view::BrowserAppViewRequest;
use crate::transport::room_browser_controller::{
    RoomBrowserControllerCommand, RoomBrowserControllerResult,
};

/// Bounded Begin lease TTL so an abrupt Setup crash or lost reply cannot wedge
/// App Tab admission on a live host indefinitely.
const APP_TAB_CUTOVER_LEASE_TTL: Duration = Duration::from_secs(300);
/// Keep completed hosts' controller leases alive during multi-batch fan-out (1/3 of TTL).
const APP_TAB_CUTOVER_LEASE_KEEPALIVE: Duration = Duration::from_secs(100);
const APP_TAB_CUTOVER_COMMIT_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Per-RPC wait slice before Begin/Verify/CommitStop returns a resumable `inProgress` status
/// so multi-batch Room fan-outs never hit CLI or Setup subprocess timeouts.
const APP_TAB_CUTOVER_BEGIN_SYNC_WAIT: Duration = Duration::from_secs(25);
const MAX_ROOM_CUTOVER_CONCURRENCY: usize = 8;
const MAX_SAVED_CUTOVER_RECEIPTS: usize = 128;
static NEXT_CUTOVER_SAVE_RECEIPT_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_CUTOVER_BACKEND_COMMIT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
struct CommitStopFenceGuard {
    flag: Arc<AtomicBool>,
    keep_fenced: bool,
}

impl Drop for CommitStopFenceGuard {
    fn drop(&mut self) {
        if !self.keep_fenced {
            self.flag.store(false, Ordering::Release);
        }
    }
}

#[derive(Debug)]
pub(crate) struct CommitStopHold {
    fence: CommitStopFenceGuard,
    _write_guard: tokio::sync::OwnedRwLockWriteGuard<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CutoverFanoutPhase {
    Begin,
    Verify,
    CommitStop,
}

pub(crate) type CutoverCaptureOutcome = (Vec<Value>, Vec<Value>);
pub(crate) type CutoverCaptureResultSlot = Arc<std::sync::Mutex<Option<CutoverCaptureOutcome>>>;
pub(crate) type CommitStopHoldSlot = Arc<std::sync::Mutex<Option<CommitStopHold>>>;
pub(crate) type HostDeadlineMap = Arc<std::sync::Mutex<BTreeMap<String, Instant>>>;
pub(crate) type HostResultMap = Arc<std::sync::Mutex<BTreeMap<String, (Instant, Value)>>>;

const MAX_FLEET_RENEWAL_CONCURRENCY: usize = 256;

fn renewal_concurrency_for_fleet(room_count: usize) -> usize {
    // Size renewal parallelism with fleet size so every active controller can be
    // reached well inside its 300s lease window even when each peer Verify takes up
    // to the 50s peer budget (ceil(N / 2) completes a full fleet wave in <= 2 RPCs).
    MAX_ROOM_CUTOVER_CONCURRENCY
        .max(room_count.div_ceil(2))
        .min(MAX_FLEET_RENEWAL_CONCURRENCY)
}

#[derive(Debug)]
pub(crate) struct AppTabCutoverCaptureTask {
    pub operation_id: String,
    pub phase: CutoverFanoutPhase,
    pub total_hosts: usize,
    pub completed_hosts: Arc<AtomicUsize>,
    pub done: Arc<AtomicBool>,
    pub result: CutoverCaptureResultSlot,
    pub host_deadlines: HostDeadlineMap,
    pub keepalive_unfenced: Arc<AtomicBool>,
    pub notify: Arc<tokio::sync::Notify>,
    pub abort_handle: tokio::task::AbortHandle,
    pub commit_stop_hold: CommitStopHoldSlot,
}

#[derive(Debug, Default)]
pub(crate) struct AppTabCutoverLeaseState {
    pub active: Option<AppTabCutoverLease>,
    pub used_operation_ids: BTreeSet<String>,
    pub active_capture: Option<Arc<AppTabCutoverCaptureTask>>,
    pub handoff_keepalive: Option<tokio::task::AbortHandle>,
    pub last_host_deadlines: BTreeMap<String, Instant>,
    #[cfg(test)]
    pub begin_sync_wait_override_ms: Option<u64>,
    #[cfg(test)]
    pub lease_keepalive_override_ms: Option<u64>,
    #[cfg(test)]
    pub lease_ttl_override_ms: Option<u64>,
    #[cfg(test)]
    pub max_room_concurrency_override: Option<usize>,
}

fn release_capture_task(task: Arc<AppTabCutoverCaptureTask>) {
    task.abort_handle.abort();
    if let Ok(mut hold) = task.commit_stop_hold.lock() {
        let _ = hold.take();
    }
    task.notify.notify_waiters();
}

#[derive(Clone)]
struct HostRenewalTracker {
    track_latest_outcome: bool,
    deadlines: HostDeadlineMap,
    latest_results: HostResultMap,
    unfenced: Arc<AtomicBool>,
}

impl HostRenewalTracker {
    fn record_outcome(&self, scope: &str, result: &Value, rpc_started: Instant) -> Option<Instant> {
        if self.track_latest_outcome {
            if let Ok(mut results) = self.latest_results.lock() {
                let should_replace = results
                    .get(scope)
                    .is_none_or(|(prev_started, _)| rpc_started >= *prev_started);
                if should_replace {
                    results.insert(scope.to_string(), (rpc_started, result.clone()));
                }
            }
        }
        if result.get("admissionClosed") == Some(&Value::Bool(false)) {
            self.unfenced.store(true, Ordering::Release);
            let now = Instant::now();
            if let Ok(mut map) = self.deadlines.lock() {
                map.insert(scope.to_string(), now);
            }
            return Some(now);
        }
        if let Some(remaining_ms) = result.get("leaseRemainingMs").and_then(Value::as_u64) {
            let ack_deadline = rpc_started + Duration::from_millis(remaining_ms);
            if let Ok(mut map) = self.deadlines.lock() {
                map.entry(scope.to_string())
                    .and_modify(|existing| {
                        if ack_deadline > *existing {
                            *existing = ack_deadline;
                        }
                    })
                    .or_insert(ack_deadline);
            }
            return Some(ack_deadline);
        }
        None
    }

    fn record_unreachable(&self, scope: &str, rpc_started: Instant, message: String) {
        if !self.track_latest_outcome {
            return;
        }
        let synthetic = json!({
            "ready": false,
            "admissionClosed": false,
            "blockers": [{
                "kind": "host_unreachable",
                "message": message,
            }],
        });
        let _ = self.record_outcome(scope, &synthetic, rpc_started);
    }
}

struct EdfRenewalQueue {
    deadlines: BTreeMap<String, Instant>,
    in_flight: BTreeSet<String>,
}

struct EdfInFlightGuard {
    queue: Arc<std::sync::Mutex<EdfRenewalQueue>>,
    scope: String,
    wake: Arc<tokio::sync::Notify>,
}

impl Drop for EdfInFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.lock() {
            q.in_flight.remove(&self.scope);
        }
        self.wake.notify_one();
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AppTabCutoverLease {
    pub operation_id: String,
    pub expires_at: Instant,
    /// Minted when Verify succeeds (`ready: true`); prevents any concurrent or
    /// queued Abort (without this token) or racing Begin from releasing the
    /// verified fence between Verify returning and the service manager stopping
    /// the kernel.
    pub verified_handoff_token: Option<String>,
    /// True once CommitStop has consumed the verified operation and triggered
    /// graceful kernel shutdown under the held fence.
    pub committed_for_shutdown: bool,
}

impl KernelRuntimeState {
    pub(crate) fn cutover_shutdown_notify(&self) -> std::sync::Arc<tokio::sync::Notify> {
        std::sync::Arc::clone(&self.owned.app_tab_cutover_shutdown)
    }

    pub(crate) fn local_owner_user_id(&self) -> String {
        self.owned.config_projection.local_owner_user_id()
    }

    pub(crate) fn is_app_tab_cutover_active(&self) -> bool {
        self.active_app_tab_cutover_lease().is_some()
    }

    pub(crate) fn next_app_cutover_backend_commit_seq(&self) -> u64 {
        NEXT_CUTOVER_BACKEND_COMMIT_SEQ.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn enter_app_view_cutover_call(
        &self,
    ) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
        if self
            .owned
            .app_tab_cutover_commit_stopping
            .load(Ordering::Acquire)
        {
            // If Setup stopped polling an uncommitted CommitStop and its operation lease
            // expired, reap the abandoned task and release the shutdown write fence here
            // on normal App entry without requiring another cutover command.
            let _ = self.active_app_tab_cutover_lease();
            if self
                .owned
                .app_tab_cutover_commit_stopping
                .load(Ordering::Acquire)
            {
                return None;
            }
        }
        let guard = self
            .owned
            .app_tab_cutover_call_gate
            .clone()
            .try_read_owned()
            .ok()?;
        if self
            .owned
            .app_tab_cutover_commit_stopping
            .load(Ordering::Acquire)
        {
            return None;
        }
        Some(guard)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_app_cutover_backend_commit_watermark(
        &self,
        scope_or_session: &str,
        installation_id: &str,
        target_id: &str,
        method: &str,
        params: &Value,
        value: &Value,
        backend_commit_seq: u64,
    ) {
        const SAVE_METHODS: &[&str] = &[
            "save",
            "save_workbook",
            "save_document",
            "save_scene",
            "commit",
            "persist",
            "write_state",
            "put_state",
        ];
        if !SAVE_METHODS.contains(&method) {
            return;
        }
        let rev = ["savedRevision", "saved_revision", "version", "revision"]
            .into_iter()
            .find_map(|key| match value.get(key) {
                Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            });
        let Some(saved_revision) = rev else {
            return;
        };
        let document_key = extract_document_key_from_call(method, params, value);
        let mut receipt = json!({
            "saveReceiptId": format!("backend-commit:{installation_id}:{backend_commit_seq}:{saved_revision}"),
            "savedRevision": saved_revision,
            "installation": installation_id,
            "targetId": target_id,
            "method": method,
            "backendWatermark": true,
        });
        if let (Some(doc_key), Some(obj)) = (document_key, receipt.as_object_mut()) {
            obj.insert("documentKey".into(), Value::String(doc_key));
        }
        self.record_app_cutover_save_receipt_with_commit_seq(
            scope_or_session,
            receipt,
            Some(backend_commit_seq),
        );
    }

    #[cfg(test)]
    pub(crate) fn record_app_cutover_save_receipt(&self, session_id: &str, receipt: Value) {
        self.record_app_cutover_save_receipt_with_commit_seq(session_id, receipt, None);
    }

    pub(crate) fn record_app_cutover_save_receipt_with_commit_seq(
        &self,
        scope_or_session: &str,
        mut receipt: Value,
        backend_commit_seq: Option<u64>,
    ) {
        let seq = NEXT_CUTOVER_SAVE_RECEIPT_SEQ.fetch_add(1, Ordering::Relaxed);
        let scope_label = if scope_or_session.starts_with("user:")
            || scope_or_session.starts_with("room:")
            || scope_or_session.starts_with("profile:")
        {
            scope_or_session.to_string()
        } else {
            format!("room:{scope_or_session}")
        };
        if let Some(obj) = receipt.as_object_mut() {
            obj.entry("scope")
                .or_insert_with(|| Value::String(scope_label));
            obj.insert("recordedSeq".into(), json!(seq));
            if let Some(commit_seq) = backend_commit_seq {
                obj.insert("backendCommitSeq".into(), json!(commit_seq));
            }
        }
        let receipt_id = receipt
            .get("saveReceiptId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let Ok(mut guard) = self.owned.app_cutover_save_receipts.lock() else {
            return;
        };
        if let Some(id) = receipt_id {
            guard.retain(|entry| entry.get("saveReceiptId").and_then(Value::as_str) != Some(&id));
        }
        guard.push(receipt);
        if guard.len() > MAX_SAVED_CUTOVER_RECEIPTS {
            let drain = guard.len() - MAX_SAVED_CUTOVER_RECEIPTS;
            guard.drain(0..drain);
        }
    }

    fn collect_app_cutover_save_receipts(&self, hosts: &[Value]) -> Vec<Value> {
        let mut by_id: BTreeMap<String, usize> = BTreeMap::new();
        let mut receipts: Vec<Value> = Vec::new();
        let mut push_receipt = |mut entry: Value, scope_hint: Option<&str>| {
            if let (Some(scope), Some(obj)) = (scope_hint, entry.as_object_mut()) {
                obj.entry("scope")
                    .or_insert_with(|| Value::String(scope.to_string()));
            }
            let key = entry
                .get("saveReceiptId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(id) = key {
                if let Some(&idx) = by_id.get(&id) {
                    // Merge kernel-authoritative ordering metadata or fuller host metadata into the existing entry.
                    if let (Some(existing), Some(incoming)) =
                        (receipts[idx].as_object_mut(), entry.as_object())
                    {
                        for (field, val) in incoming {
                            if matches!(field.as_str(), "recordedSeq" | "backendCommitSeq")
                                || !existing.contains_key(field)
                            {
                                existing.insert(field.clone(), val.clone());
                            }
                        }
                    }
                    return;
                }
                by_id.insert(id, receipts.len());
            }
            receipts.push(entry);
        };
        if let Ok(guard) = self.owned.app_cutover_save_receipts.lock() {
            for item in guard.iter() {
                push_receipt(item.clone(), None);
            }
        }
        for host in hosts {
            let host_scope = host.get("scope").and_then(Value::as_str);
            if let Some(items) = host
                .get("result")
                .and_then(|r| r.get("saveReceipts"))
                .and_then(Value::as_array)
            {
                for item in items {
                    push_receipt(item.clone(), host_scope);
                }
            }
        }
        receipts
    }

    fn active_app_tab_cutover_lease(&self) -> Option<AppTabCutoverLease> {
        let (result, expired_capture, expired_handoff) = {
            let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
                return None;
            };
            match guard.active.as_ref() {
                Some(lease)
                    if lease.committed_for_shutdown || Instant::now() < lease.expires_at =>
                {
                    (Some(lease.clone()), None, None)
                }
                Some(_) => {
                    guard.active = None;
                    guard.last_host_deadlines.clear();
                    (
                        None,
                        guard.active_capture.take(),
                        guard.handoff_keepalive.take(),
                    )
                }
                None => (
                    None,
                    guard.active_capture.take(),
                    guard.handoff_keepalive.take(),
                ),
            }
        };
        if let Some(handle) = expired_handoff {
            handle.abort();
        }
        if let Some(task) = expired_capture {
            release_capture_task(task);
        }
        result
    }

    fn active_app_tab_cutover_operation_id(&self) -> Option<String> {
        self.active_app_tab_cutover_lease()
            .map(|lease| lease.operation_id)
    }

    fn begin_app_tab_cutover_lease(&self, lease: AppTabCutoverLease) -> bool {
        let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
            return false;
        };
        if !guard.used_operation_ids.insert(lease.operation_id.clone()) {
            return false;
        }
        guard.active = Some(lease);
        guard.last_host_deadlines.clear();
        true
    }

    fn set_app_tab_cutover_lease(&self, lease: Option<AppTabCutoverLease>) {
        let stop_handoff = {
            let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
                return;
            };
            let clear_handoff = lease.as_ref().is_none_or(|entry| {
                entry.verified_handoff_token.is_none() || entry.committed_for_shutdown
            });
            if lease.is_none() {
                guard.last_host_deadlines.clear();
            }
            if let Some(ref entry) = lease {
                guard.used_operation_ids.insert(entry.operation_id.clone());
            }
            guard.active = lease;
            if clear_handoff {
                guard.handoff_keepalive.take()
            } else {
                None
            }
        };
        if let Some(handle) = stop_handoff {
            handle.abort();
        }
    }

    fn record_last_host_deadlines(
        &self,
        operation_id: &str,
        deadlines: &BTreeMap<String, Instant>,
    ) {
        let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
            return;
        };
        if guard
            .active
            .as_ref()
            .is_some_and(|l| l.operation_id == operation_id)
        {
            for (scope, &deadline) in deadlines {
                guard
                    .last_host_deadlines
                    .entry(scope.clone())
                    .and_modify(|existing| {
                        if deadline > *existing {
                            *existing = deadline;
                        }
                    })
                    .or_insert(deadline);
            }
        }
    }

    fn snapshot_last_host_deadlines(&self, operation_id: &str) -> BTreeMap<String, Instant> {
        let Ok(guard) = self.owned.app_tab_cutover_lease.lock() else {
            return BTreeMap::new();
        };
        if guard
            .active
            .as_ref()
            .is_some_and(|l| l.operation_id == operation_id)
        {
            guard.last_host_deadlines.clone()
        } else {
            BTreeMap::new()
        }
    }

    fn refresh_app_tab_cutover_lease_if_same(&self, operation_id: &str) {
        let ttl = self.cutover_lease_ttl();
        let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
            return;
        };
        if let Some(lease) = guard
            .active
            .as_mut()
            .filter(|l| l.operation_id == operation_id && !l.committed_for_shutdown)
        {
            lease.expires_at = Instant::now() + ttl;
        }
    }

    fn cutover_lease_ttl(&self) -> Duration {
        #[cfg(test)]
        if let Some(ms) = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .and_then(|guard| guard.lease_ttl_override_ms)
        {
            return Duration::from_millis(ms);
        }
        APP_TAB_CUTOVER_LEASE_TTL
    }

    fn max_room_cutover_concurrency(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .and_then(|guard| guard.max_room_concurrency_override)
        {
            return limit.max(1);
        }
        MAX_ROOM_CUTOVER_CONCURRENCY
    }

    fn begin_sync_wait(&self) -> Duration {
        #[cfg(test)]
        if let Some(ms) = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .and_then(|guard| guard.begin_sync_wait_override_ms)
        {
            return Duration::from_millis(ms);
        }
        APP_TAB_CUTOVER_BEGIN_SYNC_WAIT
    }

    fn lease_keepalive_interval(&self) -> Duration {
        #[cfg(test)]
        if let Some(ms) = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .and_then(|guard| guard.lease_keepalive_override_ms)
        {
            return Duration::from_millis(ms);
        }
        APP_TAB_CUTOVER_LEASE_KEEPALIVE
    }

    #[cfg(test)]
    pub(crate) fn set_begin_sync_wait_override_ms(&self, ms: Option<u64>) {
        if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
            guard.begin_sync_wait_override_ms = ms;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_lease_keepalive_override_ms(&self, ms: Option<u64>) {
        if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
            guard.lease_keepalive_override_ms = ms;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_lease_ttl_override_ms(&self, ms: Option<u64>) {
        if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
            guard.lease_ttl_override_ms = ms;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_max_room_concurrency_override(&self, limit: Option<usize>) {
        if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
            guard.max_room_concurrency_override = limit;
        }
    }

    fn stop_handoff_keepalive(&self) {
        let handle = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .and_then(|mut guard| guard.handoff_keepalive.take());
        if let Some(handle) = handle {
            handle.abort();
        }
    }

    fn start_handoff_keepalive(
        &self,
        operation_id: String,
        dispatch_kernel_host: bool,
        room_sessions: Vec<String>,
    ) {
        self.stop_handoff_keepalive();
        let rt = self.clone();
        let lease_ttl = self.cutover_lease_ttl();
        let keepalive_interval = self.lease_keepalive_interval();
        let lease_ttl_ms = lease_ttl.as_millis().max(1) as u64;
        let renew_lead = lease_ttl.saturating_sub(keepalive_interval);
        let renewal_limit = renewal_concurrency_for_fleet(room_sessions.len());
        let handle = tokio::spawn(async move {
            let mut deadlines = rt.snapshot_last_host_deadlines(&operation_id);
            let now = Instant::now();
            if dispatch_kernel_host {
                deadlines
                    .entry("kernel_browser_host".to_string())
                    .or_insert(now + lease_ttl);
            }
            for sid in &room_sessions {
                deadlines
                    .entry(format!("room:{sid}"))
                    .or_insert(now + lease_ttl);
            }
            let queue = Arc::new(std::sync::Mutex::new(EdfRenewalQueue {
                deadlines,
                in_flight: BTreeSet::new(),
            }));
            let wake = Arc::new(tokio::sync::Notify::new());
            let mut renewal_set: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
            loop {
                let still_handing_off = rt.active_app_tab_cutover_lease().is_some_and(|l| {
                    l.operation_id == operation_id
                        && l.verified_handoff_token.is_some()
                        && !l.committed_for_shutdown
                });
                if !still_handing_off {
                    renewal_set.abort_all();
                    break;
                }
                while renewal_set.try_join_next().is_some() {}
                let available = renewal_limit.saturating_sub(renewal_set.len());
                let (to_dispatch, next_due) = {
                    let mut q = match queue.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    let mut candidates: Vec<(Instant, String)> = q
                        .deadlines
                        .iter()
                        .filter(|(scope, _)| !q.in_flight.contains(*scope))
                        .map(|(scope, &dl)| (dl, scope.clone()))
                        .collect();
                    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    let now = Instant::now();
                    let mut dispatch = Vec::new();
                    let mut earliest_future: Option<Instant> = None;
                    for (dl, scope) in candidates {
                        if now + renew_lead >= dl {
                            if dispatch.len() < available {
                                q.in_flight.insert(scope.clone());
                                dispatch.push(scope);
                            }
                        } else {
                            earliest_future = Some(dl.checked_sub(renew_lead).unwrap_or(now));
                            break;
                        }
                    }
                    (dispatch, earliest_future)
                };
                for scope in to_dispatch {
                    let rt_k = rt.clone();
                    let op_k = operation_id.clone();
                    let q_k = queue.clone();
                    let w_k = wake.clone();
                    renewal_set.spawn(async move {
                        let _guard = EdfInFlightGuard {
                            queue: q_k.clone(),
                            scope: scope.clone(),
                            wake: w_k,
                        };
                        let renew_started = Instant::now();
                        let renew_req = BrowserAppViewRequest::CutoverVerify {
                            operation_id: op_k.clone(),
                            lease_ttl_ms,
                        };
                        let mut updated_deadline = renew_started + lease_ttl;
                        if scope == "kernel_browser_host" {
                            let browser_host = rt_k.owned.kernel_browser_host.clone();
                            let m = renew_req.method();
                            let p = renew_req.params();
                            if let Ok(Ok(results)) = tokio::task::spawn_blocking(move || {
                                browser_host.cutover_barrier(m, p, None)
                            })
                            .await
                            {
                                let mut min_dl: Option<Instant> = None;
                                let mut acks = BTreeMap::new();
                                for (k_scope, val) in results {
                                    if let Some(rem) =
                                        val.get("leaseRemainingMs").and_then(Value::as_u64)
                                    {
                                        let dl = renew_started + Duration::from_millis(rem);
                                        acks.insert(k_scope, dl);
                                        min_dl = Some(min_dl.map_or(dl, |cur| cur.min(dl)));
                                    }
                                }
                                if !acks.is_empty() {
                                    rt_k.record_last_host_deadlines(&op_k, &acks);
                                }
                                if let Some(dl) = min_dl {
                                    updated_deadline = dl;
                                }
                            }
                        } else if let Some(sid) = scope.strip_prefix("room:") {
                            if let Ok(RoomBrowserControllerResult::AppView {
                                result: Some(value),
                            }) = Box::pin(rt_k.room_browser_controller_command(
                                sid,
                                RoomBrowserControllerCommand::AppView { request: renew_req },
                            ))
                            .await
                            {
                                if let Some(rem) =
                                    value.get("leaseRemainingMs").and_then(Value::as_u64)
                                {
                                    updated_deadline = renew_started + Duration::from_millis(rem);
                                    let mut acks = BTreeMap::new();
                                    acks.insert(scope.clone(), updated_deadline);
                                    rt_k.record_last_host_deadlines(&op_k, &acks);
                                }
                            }
                        }
                        if let Ok(mut q) = q_k.lock() {
                            let floor = Instant::now() + keepalive_interval;
                            q.deadlines.insert(scope, updated_deadline.max(floor));
                        }
                    });
                }
                if renewal_set.len() >= renewal_limit {
                    tokio::select! {
                        Some(_) = renewal_set.join_next() => {}
                        _ = tokio::time::sleep(keepalive_interval) => {}
                    }
                } else {
                    let sleep_target = next_due
                        .map(tokio::time::Instant::from_std)
                        .unwrap_or_else(|| tokio::time::Instant::now() + keepalive_interval);
                    tokio::select! {
                        Some(_) = renewal_set.join_next(), if !renewal_set.is_empty() => {}
                        _ = wake.notified() => {}
                        _ = tokio::time::sleep_until(sleep_target) => {}
                    }
                }
            }
        });
        let abort_handle = handle.abort_handle();
        let prev = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .and_then(|mut guard| guard.handoff_keepalive.replace(abort_handle));
        if let Some(prev) = prev {
            prev.abort();
        }
    }

    fn cancel_active_app_tab_cutover_capture(&self) {
        let (task, handoff) = self
            .owned
            .app_tab_cutover_lease
            .lock()
            .ok()
            .map(|mut guard| (guard.active_capture.take(), guard.handoff_keepalive.take()))
            .unwrap_or((None, None));
        if let Some(handle) = handoff {
            handle.abort();
        }
        if let Some(task) = task {
            release_capture_task(task);
        }
    }

    fn active_app_tab_cutover_capture(
        &self,
        operation_id: &str,
    ) -> Option<Arc<AppTabCutoverCaptureTask>> {
        let guard = self.owned.app_tab_cutover_lease.lock().ok()?;
        guard
            .active_capture
            .as_ref()
            .filter(|task| task.operation_id == operation_id)
            .cloned()
    }

    fn clear_active_app_tab_cutover_capture(&self, operation_id: &str) {
        let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() else {
            return;
        };
        if guard
            .active_capture
            .as_ref()
            .is_some_and(|task| task.operation_id == operation_id)
        {
            guard.active_capture = None;
        }
    }

    pub(crate) async fn execute_app_tab_cutover_barrier(
        &self,
        action: AppTabCutoverBarrierAction,
        requested_operation_id: Option<String>,
        requested_handoff_token: Option<String>,
        resolution: Option<Value>,
        authenticated_owner: String,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // Serialize Begin / Verify / Abort operation transitions so an overlapping
        // Abort cannot release a controller mid-Verify and let Verify report ready: true.
        let _op_guard = if action != AppTabCutoverBarrierAction::Resolve {
            Some(self.owned.app_tab_cutover_op_lock.lock().await)
        } else {
            None
        };
        let requested_op_id = requested_operation_id
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let requested_token = requested_handoff_token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let lease_ttl = self.cutover_lease_ttl();
        let lease_ttl_ms = lease_ttl.as_millis().max(1) as u64;
        let max_room_concurrency = self.max_room_cutover_concurrency();
        // Anchor lease renewal BEFORE fan-out so controller fan-out latency is subtracted
        // from rather than added to the remaining live-fence window.
        let mut op_started = Instant::now();
        let rpc_deadline = tokio::time::Instant::now() + self.begin_sync_wait();
        let mut resolve_target_scope: Option<String> = None;
        let mut commit_stop_hold_guard: Option<CommitStopHold> = None;
        let mut resumed_fanout_task: Option<Arc<AppTabCutoverCaptureTask>> = None;
        let (request, operation_id) = match action {
            AppTabCutoverBarrierAction::Begin => {
                if let Some(active) = self.active_app_tab_cutover_lease() {
                    if active.verified_handoff_token.is_some() {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_stop_handoff_active",
                                "message": format!(
                                    "Cannot start a replacement cutover while verified operation {} is handing off to service stop",
                                    active.operation_id
                                ),
                            })],
                            state: json!({
                                "action": "begin",
                                "operationId": active.operation_id,
                                "admissionClosed": true,
                                "hosts": [],
                                "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                            }),
                        });
                    }
                }
                let op_id = requested_op_id
                    .unwrap_or_else(|| format!("cutover-op-{:016x}", rand::random::<u64>()));
                let new_lease = AppTabCutoverLease {
                    operation_id: op_id.clone(),
                    expires_at: op_started + lease_ttl,
                    verified_handoff_token: None,
                    committed_for_shutdown: false,
                };
                if !self.begin_app_tab_cutover_lease(new_lease) {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_operation_id_reused",
                            "operationId": op_id,
                            "message": format!(
                                "Cutover Begin rejected: operation {} was already used for an earlier capture; call Verify on the active operation or start Begin with a fresh operationId",
                                op_id
                            ),
                        })],
                        state: json!({
                            "action": "begin",
                            "operationId": self.active_app_tab_cutover_operation_id(),
                            "requestedOperationId": op_id,
                            "admissionClosed": self.is_app_tab_cutover_active(),
                            "hosts": [],
                            "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                        }),
                    });
                }
                self.cancel_active_app_tab_cutover_capture();
                (
                    BrowserAppViewRequest::CutoverBegin {
                        operation_id: op_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(op_id),
                )
            }
            AppTabCutoverBarrierAction::Verify => {
                let Some(active) = self.active_app_tab_cutover_lease() else {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_not_started",
                            "message": "App Tab cutover barrier has not been started or its lease expired on this kernel",
                        })],
                        state: json!({
                            "action": "verify",
                            "admissionClosed": false,
                            "hosts": [],
                            "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                        }),
                    });
                };
                if let Some(req_op) = requested_op_id.as_deref() {
                    if req_op != active.operation_id {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_operation_mismatch",
                                "message": format!(
                                    "Cutover Verify operation mismatch (expected {}, got {req_op})",
                                    active.operation_id
                                ),
                            })],
                            state: json!({
                                "action": "verify",
                                "operationId": active.operation_id,
                                "requestedOperationId": req_op,
                                "admissionClosed": true,
                                "hosts": [],
                                "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                            }),
                        });
                    }
                }
                self.stop_handoff_keepalive();
                if let Some(capture) = self.active_app_tab_cutover_capture(&active.operation_id) {
                    match capture.phase {
                        CutoverFanoutPhase::Begin => {
                            let done = await_capture_until(&capture, rpc_deadline).await;
                            if !done {
                                self.refresh_app_tab_cutover_lease_if_same(&active.operation_id);
                                let completed = capture.completed_hosts.load(Ordering::Acquire);
                                let total = capture.total_hosts;
                                return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                                    ready: false,
                                    blockers: vec![json!({
                                        "kind": "cutover_capture_in_progress",
                                        "message": format!(
                                            "Cutover capture in progress ({completed}/{total} hosts completed)"
                                        ),
                                    })],
                                    state: json!({
                                        "action": "verify",
                                        "phase": "capture",
                                        "operationId": active.operation_id,
                                        "admissionClosed": true,
                                        "inProgress": true,
                                        "completedHosts": completed,
                                        "totalHosts": total,
                                        "hosts": [],
                                        "saveReceipts": self.collect_app_cutover_save_receipts(&[]),
                                    }),
                                });
                            }
                            if let Ok(deadlines) = capture.host_deadlines.lock() {
                                self.record_last_host_deadlines(&active.operation_id, &deadlines);
                            }
                            self.clear_active_app_tab_cutover_capture(&active.operation_id);
                            op_started = Instant::now();
                        }
                        CutoverFanoutPhase::Verify => {
                            resumed_fanout_task = Some(capture);
                        }
                        CutoverFanoutPhase::CommitStop => {
                            self.cancel_active_app_tab_cutover_capture();
                        }
                    }
                }
                self.set_app_tab_cutover_lease(Some(AppTabCutoverLease {
                    operation_id: active.operation_id.clone(),
                    expires_at: op_started + lease_ttl,
                    verified_handoff_token: active.verified_handoff_token.clone(),
                    committed_for_shutdown: active.committed_for_shutdown,
                }));
                (
                    BrowserAppViewRequest::CutoverVerify {
                        operation_id: active.operation_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(active.operation_id),
                )
            }
            AppTabCutoverBarrierAction::CommitStop => {
                let Some(active) = self.active_app_tab_cutover_lease() else {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_not_started",
                            "message": "Cannot commit cutover shutdown: barrier has not been started or its lease expired",
                        })],
                        state: json!({
                            "action": "commit_stop",
                            "committed": false,
                            "admissionClosed": false,
                            "hosts": [],
                        }),
                    });
                };
                if requested_op_id.as_deref() != Some(active.operation_id.as_str()) {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_operation_mismatch",
                            "message": format!(
                                "Cannot commit cutover shutdown: operation mismatch (expected {}, got {:?})",
                                active.operation_id, requested_op_id
                            ),
                        })],
                        state: json!({
                            "action": "commit_stop",
                            "committed": false,
                            "operationId": active.operation_id,
                            "admissionClosed": true,
                            "hosts": [],
                        }),
                    });
                }
                if active.verified_handoff_token.is_none()
                    || requested_token.as_deref() != active.verified_handoff_token.as_deref()
                {
                    return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                        ready: false,
                        blockers: vec![json!({
                            "kind": "cutover_stop_handoff_protected",
                            "message": format!(
                                "Cannot commit cutover shutdown: operation {} requires the verified handoffToken",
                                active.operation_id
                            ),
                        })],
                        state: json!({
                            "action": "commit_stop",
                            "committed": false,
                            "operationId": active.operation_id,
                            "admissionClosed": true,
                            "hosts": [],
                        }),
                    });
                }
                self.stop_handoff_keepalive();
                self.refresh_app_tab_cutover_lease_if_same(&active.operation_id);
                if let Some(existing) = self
                    .active_app_tab_cutover_capture(&active.operation_id)
                    .filter(|task| task.phase == CutoverFanoutPhase::CommitStop)
                {
                    resumed_fanout_task = Some(existing);
                } else {
                    // Atomically fence all new App backend calls and drain every in-flight App
                    // view save (including its Respond receipt recording) BEFORE querying any
                    // controller or validating cross-host Saved resolutions for shutdown.
                    self.owned
                        .app_tab_cutover_commit_stopping
                        .store(true, Ordering::Release);
                    let fence = CommitStopFenceGuard {
                        flag: Arc::clone(&self.owned.app_tab_cutover_commit_stopping),
                        keep_fenced: false,
                    };
                    let Ok(write_guard) = tokio::time::timeout(
                        APP_TAB_CUTOVER_COMMIT_DRAIN_TIMEOUT,
                        self.owned.app_tab_cutover_call_gate.clone().write_owned(),
                    )
                    .await
                    else {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_inflight_save_pending",
                                "message": "Timed out draining in-flight App backend save calls at CommitStop",
                            })],
                            state: json!({
                                "action": "commit_stop",
                                "committed": false,
                                "operationId": active.operation_id,
                                "admissionClosed": true,
                                "hosts": [],
                            }),
                        });
                    };
                    commit_stop_hold_guard = Some(CommitStopHold {
                        fence,
                        _write_guard: write_guard,
                    });
                }
                (
                    BrowserAppViewRequest::CutoverVerify {
                        operation_id: active.operation_id.clone(),
                        lease_ttl_ms,
                    },
                    Some(active.operation_id),
                )
            }
            AppTabCutoverBarrierAction::Abort => {
                if let Some(active) = self.active_app_tab_cutover_lease() {
                    if active.committed_for_shutdown {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_shutdown_committed",
                                "message": format!(
                                    "Refused cutover Abort: operation {} has already committed graceful kernel shutdown",
                                    active.operation_id
                                ),
                            })],
                            state: json!({
                                "action": "abort",
                                "ignored": true,
                                "operationId": active.operation_id,
                                "admissionClosed": true,
                                "hosts": [],
                            }),
                        });
                    }
                    if requested_op_id.as_deref() != Some(active.operation_id.as_str()) {
                        return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                            ready: false,
                            blockers: vec![json!({
                                "kind": "cutover_operation_mismatch",
                                "message": format!(
                                    "Refused cutover Abort: active operation {} does not match requested operation {:?}",
                                    active.operation_id, requested_op_id
                                ),
                            })],
                            state: json!({
                                "action": "abort",
                                "ignored": true,
                                "operationId": active.operation_id,
                                "requestedOperationId": requested_op_id,
                                "admissionClosed": true,
                                "hosts": [],
                            }),
                        });
                    }
                    if let Some(expected_token) = active.verified_handoff_token.as_deref() {
                        if requested_token.as_deref() != Some(expected_token) {
                            return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                                ready: false,
                                blockers: vec![json!({
                                    "kind": "cutover_stop_handoff_protected",
                                    "message": format!(
                                        "Refused cutover Abort: verified operation {} is owned through service stop handoff and requires its handoffToken",
                                        active.operation_id
                                    ),
                                })],
                                state: json!({
                                    "action": "abort",
                                    "ignored": true,
                                    "operationId": active.operation_id,
                                    "admissionClosed": true,
                                    "hosts": [],
                                }),
                            });
                        }
                    }
                    self.cancel_active_app_tab_cutover_capture();
                    (
                        BrowserAppViewRequest::CutoverAbort {
                            operation_id: Some(active.operation_id.clone()),
                        },
                        Some(active.operation_id),
                    )
                } else {
                    self.cancel_active_app_tab_cutover_capture();
                    (
                        BrowserAppViewRequest::CutoverAbort {
                            operation_id: requested_op_id.clone(),
                        },
                        requested_op_id,
                    )
                }
            }
            AppTabCutoverBarrierAction::Resolve => {
                let mut map = match resolution {
                    Some(Value::Object(map)) => map,
                    _ => {
                        return Err(DaemonError::MachineRequest {
                            code: "invalid_request".into(),
                            message:
                                "App Tab cutover resolve requires a JSON object resolution payload"
                                    .into(),
                        });
                    }
                };
                // Route every resolution strictly to the single host scope the owner approved
                // so identical profile draft IDs across two Rooms or profiles never cross-resolve.
                let target_scope = map
                    .get("scope")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| DaemonError::MachineRequest {
                        code: "invalid_request".into(),
                        message: "App Tab cutover resolve requires the target host 'scope' from the reported blocker (e.g. 'room:<session_id>', 'user:<user>', or 'profile:<key>')".into(),
                    })?;
                if !target_scope.starts_with("room:")
                    && !target_scope.starts_with("user:")
                    && !target_scope.starts_with("profile:")
                {
                    return Err(DaemonError::MachineRequest {
                        code: "invalid_request".into(),
                        message: format!(
                            "Unsupported App Tab cutover resolve host scope: {target_scope}"
                        ),
                    });
                }
                resolve_target_scope = Some(target_scope);
                let caller_op_id = requested_op_id.clone().or_else(|| {
                    map.get("operationId")
                        .or_else(|| map.get("operation_id"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                });
                let is_uncaptured_discard = map.get("acknowledgeCaptureFailure")
                    == Some(&Value::Bool(true))
                    || (map.get("kind").and_then(Value::as_str) == Some("discarded")
                        && map
                            .get("sha256")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .is_none());
                let active_op_id = self.active_app_tab_cutover_operation_id();
                if is_uncaptured_discard {
                    let Some(bound_op) = caller_op_id.as_deref() else {
                        return Err(DaemonError::MachineRequest {
                            code: "invalid_request".into(),
                            message: "Uncaptured Tab discard confirmation requires 'operationId' matching the active cutover operation".into(),
                        });
                    };
                    if active_op_id.as_deref() != Some(bound_op) {
                        return Err(DaemonError::MachineRequest {
                            code: "app_cutover_operation_changed".into(),
                            message: format!(
                                "Uncaptured Tab discard operationId {bound_op} does not match active cutover operation {active_op_id:?}"
                            ),
                        });
                    }
                } else if let (Some(bound_op), Some(active_op)) =
                    (caller_op_id.as_deref(), active_op_id.as_deref())
                {
                    if bound_op != active_op {
                        return Err(DaemonError::MachineRequest {
                            code: "app_cutover_operation_changed".into(),
                            message: format!(
                                "Cutover resolution operationId {bound_op} does not match active cutover operation {active_op}"
                            ),
                        });
                    }
                }
                if let Some(bound_op) = caller_op_id.clone() {
                    map.insert("operationId".into(), Value::String(bound_op));
                }
                // Never trust caller-supplied internal owner fields; stamp the kernel-authenticated owner.
                map.remove("_authenticatedOwner");
                map.remove("_authenticated_owner");
                map.insert(
                    "_authenticatedOwner".into(),
                    Value::String(authenticated_owner),
                );
                (
                    BrowserAppViewRequest::CutoverResolve {
                        resolution: Value::Object(map),
                    },
                    caller_op_id.or(active_op_id),
                )
            }
        };

        let mut blockers: Vec<Value> = Vec::new();
        let mut hosts: Vec<Value> = Vec::new();
        let mut resolve_matched = 0usize;

        // 1. User-domain kernel browser hosts (both live and cold on-disk profiles) AND
        // 2. Active Room browser controllers (running environment slices + locally leased
        // Room browser controllers) fan out concurrently with bounded concurrency so
        // multiple slow-but-healthy hosts/Tabs never serialize past Setup's RPC deadline.
        let dispatch_kernel_host = match resolve_target_scope.as_deref() {
            None => true,
            Some(scope) => scope.starts_with("user:") || scope.starts_with("profile:"),
        };
        let dispatch_rooms = match resolve_target_scope.as_deref() {
            None => true,
            Some(scope) => scope.starts_with("room:"),
        };
        let target_room_sessions: Vec<String> = if dispatch_rooms {
            let mut room_sessions: BTreeSet<String> = self
                .owned
                .session_store
                .list_all_sessions()
                .into_iter()
                .filter_map(|session| {
                    let slice = self.owned.slice_store.environment_slice(session.id())?;
                    (slice.status == crate::slice::SliceStatus::Running)
                        .then(|| session.id().to_string())
                })
                .collect();
            if self
                .owned
                .config_projection
                .snapshot()
                .room_environment_worker_binding
                .is_none()
            {
                if let Some(local_session_id) = self
                    .owned
                    .browser_controller_processes
                    .local_leased_session_id()
                {
                    room_sessions.insert(local_session_id);
                }
            }
            let target_room_session = resolve_target_scope
                .as_deref()
                .and_then(|scope| scope.strip_prefix("room:"));
            room_sessions
                .into_iter()
                .filter(|session_id| target_room_session.is_none_or(|wanted| session_id == wanted))
                .collect()
        } else {
            Vec::new()
        };

        let mut fanout_host_deadlines: Option<BTreeMap<String, Instant>> = None;
        let mut fanout_keepalive_unfenced = false;
        let handoff_room_sessions = target_room_sessions.clone();

        if matches!(
            action,
            AppTabCutoverBarrierAction::Begin
                | AppTabCutoverBarrierAction::Verify
                | AppTabCutoverBarrierAction::CommitStop
        ) {
            let phase = match action {
                AppTabCutoverBarrierAction::Begin => CutoverFanoutPhase::Begin,
                AppTabCutoverBarrierAction::Verify => CutoverFanoutPhase::Verify,
                AppTabCutoverBarrierAction::CommitStop => CutoverFanoutPhase::CommitStop,
                _ => unreachable!(),
            };
            let op_id = operation_id.clone().unwrap_or_default();
            let fanout_task = if let Some(existing) = resumed_fanout_task {
                existing
            } else {
                let total_hosts = usize::from(dispatch_kernel_host) + target_room_sessions.len();
                let completed_hosts = Arc::new(AtomicUsize::new(0));
                let done = Arc::new(AtomicBool::new(false));
                let result_slot: CutoverCaptureResultSlot = Arc::new(std::sync::Mutex::new(None));
                let host_deadlines: HostDeadlineMap =
                    Arc::new(std::sync::Mutex::new(BTreeMap::new()));
                let latest_host_results: HostResultMap =
                    Arc::new(std::sync::Mutex::new(BTreeMap::new()));
                let keepalive_unfenced = Arc::new(AtomicBool::new(false));
                let notify = Arc::new(tokio::sync::Notify::new());
                let hold_slot: CommitStopHoldSlot =
                    Arc::new(std::sync::Mutex::new(commit_stop_hold_guard.take()));

                let rt = self.clone();
                let bg_request = request.clone();
                let bg_op_id = op_id.clone();
                let bg_completed = completed_hosts.clone();
                let bg_done = done.clone();
                let bg_result = result_slot.clone();
                let bg_notify = notify.clone();
                let keepalive_interval = self.lease_keepalive_interval();
                let seeded_deadlines = self.snapshot_last_host_deadlines(&op_id);
                let track_latest_outcome = matches!(
                    phase,
                    CutoverFanoutPhase::Verify | CutoverFanoutPhase::CommitStop
                );
                let tracker = HostRenewalTracker {
                    track_latest_outcome,
                    deadlines: host_deadlines.clone(),
                    latest_results: latest_host_results.clone(),
                    unfenced: keepalive_unfenced.clone(),
                };

                let join_handle = tokio::spawn(async move {
                    use futures_util::stream::{self, StreamExt};
                    // Earliest-Deadline-First (EDF) renewal scheduler sized with the fleet
                    // so every active controller is renewed before its own deadline even when
                    // primary Verify/CommitStop batches saturate the primary queue.
                    let renew_lead = lease_ttl.saturating_sub(keepalive_interval);
                    let renewal_limit = renewal_concurrency_for_fleet(target_room_sessions.len());
                    let pre_schedule_keepalives = track_latest_outcome;
                    let mut initial_edf_deadlines = BTreeMap::new();
                    if pre_schedule_keepalives {
                        let phase_now = Instant::now();
                        if dispatch_kernel_host {
                            let kernel_dl = seeded_deadlines
                                .iter()
                                .filter(|(s, _)| !s.starts_with("room:"))
                                .map(|(_, &dl)| dl)
                                .min()
                                .unwrap_or(phase_now + lease_ttl);
                            initial_edf_deadlines
                                .insert("kernel_browser_host".to_string(), kernel_dl);
                        }
                        for sid in &target_room_sessions {
                            let scope = format!("room:{sid}");
                            let dl = seeded_deadlines
                                .get(&scope)
                                .copied()
                                .unwrap_or(phase_now + lease_ttl);
                            initial_edf_deadlines.insert(scope, dl);
                        }
                    }
                    let edf_queue = Arc::new(std::sync::Mutex::new(EdfRenewalQueue {
                        deadlines: initial_edf_deadlines,
                        in_flight: BTreeSet::new(),
                    }));
                    let edf_wake = Arc::new(tokio::sync::Notify::new());
                    let primary_done = Arc::new(AtomicBool::new(false));

                    let edf_renewal_fut = async {
                        let mut renewal_set: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
                        loop {
                            if !rt
                                .active_app_tab_cutover_lease()
                                .is_some_and(|l| l.operation_id == bg_op_id)
                            {
                                renewal_set.abort_all();
                                break;
                            }
                            while renewal_set.try_join_next().is_some() {}
                            if primary_done.load(Ordering::Acquire) {
                                if track_latest_outcome {
                                    // Drain already-in-flight Verify/CommitStop renewals so late
                                    // tab_navigated or host_unreachable responses are recorded
                                    // into `latest_host_results` before committing shutdown.
                                    while !renewal_set.is_empty() {
                                        if !rt
                                            .active_app_tab_cutover_lease()
                                            .is_some_and(|l| l.operation_id == bg_op_id)
                                        {
                                            renewal_set.abort_all();
                                            break;
                                        }
                                        tokio::select! {
                                            _ = renewal_set.join_next() => {}
                                            _ = tokio::time::sleep(keepalive_interval) => {}
                                        }
                                    }
                                } else {
                                    renewal_set.abort_all();
                                }
                                break;
                            }
                            let available = renewal_limit.saturating_sub(renewal_set.len());
                            let (to_dispatch, next_due) = {
                                let mut q = match edf_queue.lock() {
                                    Ok(g) => g,
                                    Err(_) => break,
                                };
                                let mut candidates: Vec<(Instant, String)> = q
                                    .deadlines
                                    .iter()
                                    .filter(|(scope, _)| !q.in_flight.contains(*scope))
                                    .map(|(scope, &dl)| (dl, scope.clone()))
                                    .collect();
                                candidates
                                    .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                                let now = Instant::now();
                                let mut dispatch = Vec::new();
                                let mut earliest_future: Option<Instant> = None;
                                for (dl, scope) in candidates {
                                    if now + renew_lead >= dl {
                                        if dispatch.len() < available {
                                            q.in_flight.insert(scope.clone());
                                            dispatch.push(scope);
                                        }
                                    } else {
                                        earliest_future =
                                            Some(dl.checked_sub(renew_lead).unwrap_or(now));
                                        break;
                                    }
                                }
                                (dispatch, earliest_future)
                            };
                            for scope in to_dispatch {
                                let rt_k = rt.clone();
                                let op_k = bg_op_id.clone();
                                let tracker_k = tracker.clone();
                                let q_k = edf_queue.clone();
                                let w_k = edf_wake.clone();
                                renewal_set.spawn(async move {
                                    let _guard = EdfInFlightGuard {
                                        queue: q_k.clone(),
                                        scope: scope.clone(),
                                        wake: w_k,
                                    };
                                    let renew_started = Instant::now();
                                    let renew_req = BrowserAppViewRequest::CutoverVerify {
                                        operation_id: op_k.clone(),
                                        lease_ttl_ms,
                                    };
                                    let mut next_deadline = renew_started + lease_ttl;
                                    if scope == "kernel_browser_host" {
                                        let browser_host = rt_k.owned.kernel_browser_host.clone();
                                        let m = renew_req.method();
                                        let p = renew_req.params();
                                        match tokio::task::spawn_blocking(move || {
                                            browser_host.cutover_barrier(m, p, None)
                                        })
                                        .await
                                        {
                                            Ok(Ok(results)) => {
                                                let mut min_dl: Option<Instant> = None;
                                                for (k_scope, value) in results {
                                                    if let Some(dl) = tracker_k.record_outcome(
                                                        &k_scope,
                                                        &value,
                                                        renew_started,
                                                    ) {
                                                        min_dl = Some(
                                                            min_dl.map_or(dl, |cur| cur.min(dl)),
                                                        );
                                                    }
                                                }
                                                if let Some(dl) = min_dl {
                                                    next_deadline = dl;
                                                }
                                            }
                                            Ok(Err(error)) => {
                                                tracker_k.record_unreachable(
                                                    "kernel_browser_host",
                                                    renew_started,
                                                    format!(
                                                        "kernel browser host cutover renewal failed: {error}"
                                                    ),
                                                );
                                            }
                                            Err(error) => {
                                                tracker_k.record_unreachable(
                                                    "kernel_browser_host",
                                                    renew_started,
                                                    format!(
                                                        "kernel browser host cutover renewal task failed: {error}"
                                                    ),
                                                );
                                            }
                                        }
                                    } else if let Some(sid) = scope.strip_prefix("room:") {
                                        match Box::pin(rt_k.room_browser_controller_command(
                                            sid,
                                            RoomBrowserControllerCommand::AppView {
                                                request: renew_req,
                                            },
                                        ))
                                        .await
                                        {
                                            Ok(RoomBrowserControllerResult::AppView {
                                                result: Some(value),
                                            }) => {
                                                if let Some(dl) = tracker_k.record_outcome(
                                                    &scope,
                                                    &value,
                                                    renew_started,
                                                ) {
                                                    next_deadline = dl;
                                                }
                                            }
                                            Ok(_) => {
                                                tracker_k.record_unreachable(
                                                    &scope,
                                                    renew_started,
                                                    "Room browser controller returned no cutover renewal state"
                                                        .into(),
                                                );
                                            }
                                            Err(error) => {
                                                tracker_k.record_unreachable(
                                                    &scope,
                                                    renew_started,
                                                    format!(
                                                        "Room browser controller cutover renewal failed: {error}"
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    if let Ok(mut q) = q_k.lock() {
                                        // Avoid tight-spinning if a host returned an expired deadline.
                                        let floor = Instant::now() + keepalive_interval;
                                        q.deadlines.insert(scope, next_deadline.max(floor));
                                    }
                                });
                            }
                            if renewal_set.len() >= renewal_limit {
                                tokio::select! {
                                    Some(_) = renewal_set.join_next() => {}
                                    _ = edf_wake.notified() => {}
                                    _ = tokio::time::sleep(keepalive_interval) => {}
                                }
                            } else {
                                let sleep_target =
                                    next_due.map(tokio::time::Instant::from_std).unwrap_or_else(
                                        || tokio::time::Instant::now() + keepalive_interval,
                                    );
                                tokio::select! {
                                    Some(_) = renewal_set.join_next(), if !renewal_set.is_empty() => {}
                                    _ = edf_wake.notified() => {}
                                    _ = tokio::time::sleep_until(sleep_target) => {}
                                }
                            }
                        }
                    };

                    let kernel_fut = async {
                        if !dispatch_kernel_host {
                            return None;
                        }
                        let _in_flight = {
                            if let Ok(mut q) = edf_queue.lock() {
                                q.in_flight.insert("kernel_browser_host".to_string());
                            }
                            EdfInFlightGuard {
                                queue: edf_queue.clone(),
                                scope: "kernel_browser_host".to_string(),
                                wake: edf_wake.clone(),
                            }
                        };
                        let rpc_started = Instant::now();
                        let browser_host = rt.owned.kernel_browser_host.clone();
                        let method = bg_request.method();
                        let params = bg_request.params();
                        let outcome = tokio::task::spawn_blocking(move || {
                            browser_host.cutover_barrier(method, params, None)
                        })
                        .await;
                        if let Ok(Ok(ref results)) = outcome {
                            let mut min_dl: Option<Instant> = None;
                            for (scope, value) in results {
                                if let Some(dl) = tracker.record_outcome(scope, value, rpc_started)
                                {
                                    min_dl = Some(min_dl.map_or(dl, |cur| cur.min(dl)));
                                }
                            }
                            let kernel_dl = min_dl.unwrap_or(rpc_started + lease_ttl);
                            if let Ok(mut q) = edf_queue.lock() {
                                q.deadlines
                                    .entry("kernel_browser_host".to_string())
                                    .and_modify(|cur| {
                                        if kernel_dl > *cur {
                                            *cur = kernel_dl;
                                        }
                                    })
                                    .or_insert(kernel_dl);
                            }
                        }
                        drop(_in_flight);
                        bg_completed.fetch_add(1, Ordering::Release);
                        bg_notify.notify_waiters();
                        Some(outcome)
                    };
                    let rooms_fut = async {
                        let rt_ref = &rt;
                        let req_ref = &bg_request;
                        let completed_ref = &bg_completed;
                        let notify_ref = &bg_notify;
                        let tracker_ref = &tracker;
                        let edf_queue_ref = &edf_queue;
                        let edf_wake_ref = &edf_wake;
                        stream::iter(target_room_sessions.into_iter().map(
                            |session_id| async move {
                                let scope = format!("room:{session_id}");
                                let _in_flight = {
                                    if let Ok(mut q) = edf_queue_ref.lock() {
                                        q.in_flight.insert(scope.clone());
                                    }
                                    EdfInFlightGuard {
                                        queue: edf_queue_ref.clone(),
                                        scope: scope.clone(),
                                        wake: edf_wake_ref.clone(),
                                    }
                                };
                                let rpc_started = Instant::now();
                                let outcome = Box::pin(rt_ref.room_browser_controller_command(
                                    &session_id,
                                    RoomBrowserControllerCommand::AppView {
                                        request: req_ref.clone(),
                                    },
                                ))
                                .await;
                                if let Ok(RoomBrowserControllerResult::AppView {
                                    result: Some(ref value),
                                }) = outcome
                                {
                                    let room_dl = tracker_ref
                                        .record_outcome(&scope, value, rpc_started)
                                        .unwrap_or(rpc_started + lease_ttl);
                                    if let Ok(mut q) = edf_queue_ref.lock() {
                                        q.deadlines
                                            .entry(scope.clone())
                                            .and_modify(|cur| {
                                                if room_dl > *cur {
                                                    *cur = room_dl;
                                                }
                                            })
                                            .or_insert(room_dl);
                                    }
                                }
                                drop(_in_flight);
                                completed_ref.fetch_add(1, Ordering::Release);
                                notify_ref.notify_waiters();
                                (scope, outcome)
                            },
                        ))
                        .buffer_unordered(max_room_concurrency)
                        .collect::<Vec<_>>()
                        .await
                    };

                    let primary_fut = async {
                        let res = tokio::join!(kernel_fut, rooms_fut);
                        primary_done.store(true, Ordering::Release);
                        edf_wake.notify_one();
                        res
                    };
                    let ((kernel_outcome, mut room_outcomes), ()) =
                        tokio::join!(primary_fut, edf_renewal_fut);
                    room_outcomes.sort_by(|(a, _), (b, _)| a.cmp(b));
                    let latest_snapshot = if track_latest_outcome {
                        latest_host_results
                            .lock()
                            .ok()
                            .map(|m| m.clone())
                            .unwrap_or_default()
                    } else {
                        BTreeMap::new()
                    };
                    let mut bg_blockers = Vec::new();
                    let mut bg_hosts = Vec::new();
                    if let Some(outcome) = kernel_outcome {
                        match outcome {
                            Ok(Ok(results)) => {
                                if let Some((_, synthetic_err)) =
                                    latest_snapshot.get("kernel_browser_host")
                                {
                                    collect_host_cutover_outcome(
                                        "kernel_browser_host".to_string(),
                                        synthetic_err.clone(),
                                        &mut bg_blockers,
                                        &mut bg_hosts,
                                    );
                                }
                                for (scope, result) in results {
                                    let effective = latest_snapshot
                                        .get(&scope)
                                        .map(|(_, val)| val.clone())
                                        .unwrap_or(result);
                                    collect_host_cutover_outcome(
                                        scope,
                                        effective,
                                        &mut bg_blockers,
                                        &mut bg_hosts,
                                    );
                                }
                            }
                            Ok(Err(error)) => {
                                bg_blockers.push(json!({
                                    "kind": "host_unreachable",
                                    "scope": "kernel_browser_host",
                                    "message": format!("kernel browser host cutover barrier failed: {error}"),
                                }));
                            }
                            Err(error) => {
                                bg_blockers.push(json!({
                                    "kind": "host_unreachable",
                                    "scope": "kernel_browser_host",
                                    "message": format!("kernel browser host cutover task failed: {error}"),
                                }));
                            }
                        }
                    }
                    for (scope, outcome) in room_outcomes {
                        match outcome {
                            Ok(RoomBrowserControllerResult::AppView {
                                result: Some(value),
                            }) => {
                                // Use the latest verification outcome recorded for this scope so
                                // a later renewal discovering tab_navigated or host loss cannot
                                // be masked by an earlier ready primary response.
                                let effective = latest_snapshot
                                    .get(&scope)
                                    .map(|(_, val)| val.clone())
                                    .unwrap_or(value);
                                collect_host_cutover_outcome(
                                    scope,
                                    effective,
                                    &mut bg_blockers,
                                    &mut bg_hosts,
                                );
                            }
                            Ok(_) => {
                                bg_blockers.push(json!({
                                    "kind": "host_unreachable",
                                    "scope": scope,
                                    "message": "Room browser controller returned no cutover barrier state",
                                }));
                            }
                            Err(error) => {
                                bg_blockers.push(json!({
                                    "kind": "host_unreachable",
                                    "scope": scope,
                                    "message": format!(
                                        "Room browser controller cutover barrier failed: {error}"
                                    ),
                                }));
                            }
                        }
                    }
                    if let Ok(mut guard) = bg_result.lock() {
                        *guard = Some((bg_blockers, bg_hosts));
                    }
                    bg_done.store(true, Ordering::Release);
                    bg_notify.notify_waiters();
                });

                let capture_task = Arc::new(AppTabCutoverCaptureTask {
                    operation_id: op_id.clone(),
                    phase,
                    total_hosts,
                    completed_hosts,
                    done,
                    result: result_slot,
                    host_deadlines,
                    keepalive_unfenced,
                    notify,
                    abort_handle: join_handle.abort_handle(),
                    commit_stop_hold: hold_slot,
                });
                if let Ok(mut guard) = self.owned.app_tab_cutover_lease.lock() {
                    guard.active_capture = Some(capture_task.clone());
                }
                capture_task
            };

            if !await_capture_until(&fanout_task, rpc_deadline).await {
                self.refresh_app_tab_cutover_lease_if_same(&op_id);
                let completed = fanout_task.completed_hosts.load(Ordering::Acquire);
                let total_hosts = fanout_task.total_hosts;
                let (action_name, phase_name, kind_name, msg_verb) = match phase {
                    CutoverFanoutPhase::Begin => {
                        ("begin", "capture", "cutover_capture_in_progress", "capture")
                    }
                    CutoverFanoutPhase::Verify => (
                        "verify",
                        "verify",
                        "cutover_verify_in_progress",
                        "verification",
                    ),
                    CutoverFanoutPhase::CommitStop => (
                        "commit_stop",
                        "commit_stop",
                        "cutover_commit_stop_in_progress",
                        "shutdown verification",
                    ),
                };
                let mut state_obj = serde_json::Map::new();
                state_obj.insert("action".into(), json!(action_name));
                state_obj.insert("phase".into(), json!(phase_name));
                state_obj.insert("operationId".into(), json!(op_id));
                if phase == CutoverFanoutPhase::CommitStop {
                    state_obj.insert("committed".into(), json!(false));
                }
                state_obj.insert(
                    "admissionClosed".into(),
                    json!(self.is_app_tab_cutover_active()),
                );
                state_obj.insert("inProgress".into(), json!(true));
                state_obj.insert("completedHosts".into(), json!(completed));
                state_obj.insert("totalHosts".into(), json!(total_hosts));
                state_obj.insert("hosts".into(), json!([]));
                if matches!(
                    phase,
                    CutoverFanoutPhase::Begin | CutoverFanoutPhase::Verify
                ) {
                    state_obj.insert(
                        "saveReceipts".into(),
                        json!(self.collect_app_cutover_save_receipts(&[])),
                    );
                }
                return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                    ready: false,
                    blockers: vec![json!({
                        "kind": kind_name,
                        "message": format!(
                            "Cutover {msg_verb} in progress ({completed}/{total_hosts} hosts completed)"
                        ),
                    })],
                    state: Value::Object(state_obj),
                });
            }

            self.clear_active_app_tab_cutover_capture(&op_id);
            if let Some(hold) = fanout_task
                .commit_stop_hold
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
            {
                commit_stop_hold_guard = Some(hold);
            }
            if let Ok(deadlines) = fanout_task.host_deadlines.lock() {
                let cloned = deadlines.clone();
                self.record_last_host_deadlines(&op_id, &cloned);
                fanout_host_deadlines = Some(cloned);
            }
            fanout_keepalive_unfenced = fanout_task.keepalive_unfenced.load(Ordering::Acquire);
            if let Some((captured_blockers, captured_hosts)) = fanout_task
                .result
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
            {
                blockers = captured_blockers;
                hosts = captured_hosts;
            }
        } else {
            let kernel_host_fut = async {
                if !dispatch_kernel_host {
                    return None;
                }
                let browser_host = self.owned.kernel_browser_host.clone();
                let method = request.method();
                let params = request.params();
                let scope_filter = resolve_target_scope.clone();
                Some(
                    tokio::task::spawn_blocking(move || {
                        browser_host.cutover_barrier(method, params, scope_filter.as_deref())
                    })
                    .await,
                )
            };

            let rooms_fut = async {
                use futures_util::stream::{self, StreamExt};
                let request_ref = &request;
                stream::iter(
                    target_room_sessions
                        .into_iter()
                        .map(|session_id| async move {
                            let scope = format!("room:{session_id}");
                            let result = Box::pin(self.room_browser_controller_command(
                                &session_id,
                                RoomBrowserControllerCommand::AppView {
                                    request: request_ref.clone(),
                                },
                            ))
                            .await;
                            (scope, result)
                        }),
                )
                .buffer_unordered(max_room_concurrency)
                .collect::<Vec<_>>()
                .await
            };

            let (kernel_host_outcome, mut room_outcomes) = tokio::join!(kernel_host_fut, rooms_fut);
            room_outcomes.sort_by(|(a, _), (b, _)| a.cmp(b));

            if let Some(outcome) = kernel_host_outcome {
                match outcome {
                    Ok(Ok(results)) => {
                        for (scope, result) in results {
                            if action == AppTabCutoverBarrierAction::Resolve {
                                if result.get("matched") != Some(&Value::Bool(false)) {
                                    resolve_matched += 1;
                                    hosts.push(json!({ "scope": scope, "result": result }));
                                }
                            } else {
                                collect_host_cutover_outcome(
                                    scope,
                                    result,
                                    &mut blockers,
                                    &mut hosts,
                                );
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        if action == AppTabCutoverBarrierAction::Resolve {
                            return Err(DaemonError::MachineRequest {
                                code: "app_cutover_resolve_failed".into(),
                                message: format!(
                                    "kernel browser host cutover resolution failed: {error}"
                                ),
                            });
                        }
                        blockers.push(json!({
                            "kind": "host_unreachable",
                            "scope": "kernel_browser_host",
                            "message": format!("kernel browser host cutover barrier failed: {error}"),
                        }));
                    }
                    Err(error) => {
                        if action == AppTabCutoverBarrierAction::Resolve {
                            return Err(DaemonError::MachineRequest {
                                code: "app_cutover_resolve_failed".into(),
                                message: format!(
                                    "kernel browser host cutover resolution task failed: {error}"
                                ),
                            });
                        }
                        blockers.push(json!({
                            "kind": "host_unreachable",
                            "scope": "kernel_browser_host",
                            "message": format!("kernel browser host cutover task failed: {error}"),
                        }));
                    }
                }
            }

            for (scope, outcome) in room_outcomes {
                match outcome {
                    Ok(RoomBrowserControllerResult::AppView {
                        result: Some(value),
                    }) => {
                        if action == AppTabCutoverBarrierAction::Resolve {
                            resolve_matched += 1;
                            hosts.push(json!({ "scope": scope, "result": value }));
                        } else {
                            collect_host_cutover_outcome(scope, value, &mut blockers, &mut hosts);
                        }
                    }
                    Ok(_) => {
                        if action != AppTabCutoverBarrierAction::Resolve {
                            blockers.push(json!({
                                "kind": "host_unreachable",
                                "scope": scope,
                                "message": "Room browser controller returned no cutover barrier state",
                            }));
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        if action == AppTabCutoverBarrierAction::Resolve {
                            if !message.contains("app_cutover_unknown_item")
                                && !message.contains("Unknown cutover item")
                            {
                                return Err(DaemonError::MachineRequest {
                                    code: "app_cutover_resolve_failed".into(),
                                    message: format!("Room browser controller cutover resolution failed ({scope}): {message}"),
                                });
                            }
                        } else {
                            blockers.push(json!({
                                "kind": "host_unreachable",
                                "scope": scope,
                                "message": format!("Room browser controller cutover barrier failed: {message}"),
                            }));
                        }
                    }
                }
            }
        }

        if action == AppTabCutoverBarrierAction::Resolve {
            if resolve_matched == 0 {
                return Err(DaemonError::MachineRequest {
                    code: "app_cutover_unknown_item".into(),
                    message: "No browser host owns the requested cutover item".into(),
                });
            }
            return Ok(LocalDaemonResponse::AppTabCutoverBarrier {
                ready: true,
                blockers: Vec::new(),
                state: json!({
                    "action": "resolve",
                    "admissionClosed": self.is_app_tab_cutover_active(),
                    "resolved": resolve_matched,
                    "hosts": hosts,
                }),
            });
        }

        if action == AppTabCutoverBarrierAction::Abort {
            self.set_app_tab_cutover_lease(None);
        }

        let save_receipts = self.collect_app_cutover_save_receipts(&hosts);
        if matches!(
            action,
            AppTabCutoverBarrierAction::Begin
                | AppTabCutoverBarrierAction::Verify
                | AppTabCutoverBarrierAction::CommitStop
        ) {
            validate_cross_host_saved_resolutions(&hosts, &save_receipts, &mut blockers);
        }

        let admission_closed = self.is_app_tab_cutover_active();
        let mut handoff_token: Option<String> = None;
        let mut lease_remaining_ms: Option<u64> = None;
        let mut shutdown_committed = false;
        if matches!(
            action,
            AppTabCutoverBarrierAction::Verify | AppTabCutoverBarrierAction::CommitStop
        ) {
            let active_lease = self.active_app_tab_cutover_lease();
            let still_same_operation = operation_id.as_deref().is_some_and(|op| {
                active_lease.as_ref().map(|l| l.operation_id.as_str()) == Some(op)
            });
            let any_host_unfenced = fanout_keepalive_unfenced
                || hosts
                    .iter()
                    .any(|h| h["result"].get("admissionClosed") == Some(&Value::Bool(false)));
            let min_host_deadline = fanout_host_deadlines
                .as_ref()
                .and_then(|deadlines| deadlines.values().copied().min())
                .or_else(|| {
                    hosts
                        .iter()
                        .filter_map(|h| h["result"].get("leaseRemainingMs").and_then(Value::as_u64))
                        .min()
                        .map(|ms| op_started + Duration::from_millis(ms))
                });
            let clamped_expires_at = {
                let kernel_deadline = active_lease
                    .as_ref()
                    .map(|l| l.expires_at)
                    .unwrap_or_else(|| op_started + lease_ttl);
                match min_host_deadline {
                    Some(host_deadline) => kernel_deadline.min(host_deadline),
                    None => kernel_deadline,
                }
            };
            let remaining = clamped_expires_at.saturating_duration_since(Instant::now());
            if !admission_closed
                || !still_same_operation
                || any_host_unfenced
                || remaining.is_zero()
            {
                blockers.push(json!({
                    "kind": "cutover_lease_lost",
                    "message": "Cutover barrier lost its active lease or fence before verification completed",
                }));
                // Clear any lost stop-handoff token on unsuccessful Verify of the same uncommitted
                // operation (for example, when a controller restarts and reports admissionClosed=false),
                // so Setup's cleanup Abort can release the kernel and remaining fenced hosts.
                if action == AppTabCutoverBarrierAction::Verify && still_same_operation {
                    if let Some(mut lease) = active_lease.filter(|l| !l.committed_for_shutdown) {
                        lease.verified_handoff_token = None;
                        self.set_app_tab_cutover_lease(Some(lease));
                    }
                }
            } else if blockers.is_empty() {
                if let Some(mut lease) = active_lease {
                    let token = lease.verified_handoff_token.clone().unwrap_or_else(|| {
                        format!("cutover-handoff-{:016x}", rand::random::<u64>())
                    });
                    lease.verified_handoff_token = Some(token.clone());
                    // Never extend the kernel lease past the current acknowledged per-controller deadline.
                    lease.expires_at = clamped_expires_at;
                    if action == AppTabCutoverBarrierAction::CommitStop {
                        lease.committed_for_shutdown = true;
                        shutdown_committed = true;
                        if let Some(ref mut hold) = commit_stop_hold_guard {
                            hold.fence.keep_fenced = true;
                        }
                    }
                    let op_id_for_handoff = lease.operation_id.clone();
                    self.set_app_tab_cutover_lease(Some(lease));
                    if action == AppTabCutoverBarrierAction::Verify {
                        self.start_handoff_keepalive(
                            op_id_for_handoff,
                            dispatch_kernel_host,
                            handoff_room_sessions,
                        );
                    }
                    handoff_token = Some(token);
                    lease_remaining_ms = Some(remaining.as_millis() as u64);
                    if shutdown_committed {
                        let notify = self.cutover_shutdown_notify();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            notify.notify_one();
                        });
                    }
                }
            } else if action == AppTabCutoverBarrierAction::Verify && still_same_operation {
                // Readiness was lost after a prior Verify (e.g. a host blocker appeared):
                // clear verified_handoff_token so the operation owner can cleanly Abort.
                if let Some(mut lease) = active_lease.filter(|l| !l.committed_for_shutdown) {
                    lease.verified_handoff_token = None;
                    self.set_app_tab_cutover_lease(Some(lease));
                }
            }
        }

        let action_label = match action {
            AppTabCutoverBarrierAction::Begin => "begin",
            AppTabCutoverBarrierAction::Verify => "verify",
            AppTabCutoverBarrierAction::CommitStop => "commit_stop",
            AppTabCutoverBarrierAction::Abort => "abort",
            AppTabCutoverBarrierAction::Resolve => "resolve",
        };
        let ready = match action {
            AppTabCutoverBarrierAction::Verify => blockers.is_empty() && admission_closed,
            AppTabCutoverBarrierAction::CommitStop => {
                blockers.is_empty() && admission_closed && shutdown_committed
            }
            _ => blockers.is_empty(),
        };
        let mut state_obj = serde_json::Map::new();
        state_obj.insert("action".into(), json!(action_label));
        state_obj.insert("operationId".into(), json!(operation_id));
        if action == AppTabCutoverBarrierAction::CommitStop {
            state_obj.insert("committed".into(), json!(shutdown_committed));
        }
        if let Some(token) = handoff_token {
            if action == AppTabCutoverBarrierAction::Verify {
                state_obj.insert("handoffToken".into(), json!(token));
            }
        }
        if let Some(remaining_ms) = lease_remaining_ms {
            state_obj.insert("leaseRemainingMs".into(), json!(remaining_ms));
        }
        state_obj.insert("admissionClosed".into(), json!(admission_closed));
        state_obj.insert("hosts".into(), json!(hosts));
        if matches!(
            action,
            AppTabCutoverBarrierAction::Begin | AppTabCutoverBarrierAction::Verify
        ) {
            state_obj.insert("saveReceipts".into(), json!(save_receipts));
        }

        Ok(LocalDaemonResponse::AppTabCutoverBarrier {
            ready,
            blockers,
            state: Value::Object(state_obj),
        })
    }
}

async fn await_capture_until(
    task: &AppTabCutoverCaptureTask,
    deadline: tokio::time::Instant,
) -> bool {
    if task.done.load(Ordering::Acquire) {
        return true;
    }
    loop {
        let notified = task.notify.notified();
        if task.done.load(Ordering::Acquire) {
            return true;
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return task.done.load(Ordering::Acquire);
        }
    }
}

fn collect_host_cutover_outcome(
    scope: String,
    result: Value,
    blockers: &mut Vec<Value>,
    hosts: &mut Vec<Value>,
) {
    if let Some(items) = result.get("blockers").and_then(Value::as_array) {
        for blocker in items {
            let mut entry = blocker.clone();
            if let Some(obj) = entry.as_object_mut() {
                obj.entry("scope")
                    .or_insert_with(|| Value::String(scope.clone()));
            }
            blockers.push(entry);
        }
    } else if result.get("ready") == Some(&Value::Bool(false)) {
        blockers.push(json!({
            "kind": "host_not_ready",
            "scope": scope,
            "message": "Browser host reported cutover not ready without blocker details",
        }));
    }
    hosts.push(json!({
        "scope": scope,
        "result": result,
    }));
}

fn non_empty_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn receipt_matches_resolved_scope(receipt: &Value, resolved: &Value) -> bool {
    // Match on EITHER shared installation ID OR shared App origin: disk-derived profile
    // drafts carry the deterministic browser origin (`https://app.<label>.invalid`) with the
    // origin label in `installation`, whereas live Room save receipts carry the installation
    // UUID alongside that exact same deterministic App origin.
    let same_installation = match (
        non_empty_str(receipt, "installation"),
        non_empty_str(resolved, "installation"),
    ) {
        (Some(r_inst), Some(res_inst)) => r_inst == res_inst,
        _ => false,
    };
    let same_origin = match (
        non_empty_str(receipt, "origin"),
        non_empty_str(resolved, "origin"),
    ) {
        (Some(r_orig), Some(res_orig)) => r_orig == res_orig,
        _ => false,
    };
    if !same_installation && !same_origin {
        return false;
    }
    match (
        non_empty_str(receipt, "documentKey"),
        non_empty_str(resolved, "documentKey"),
    ) {
        (Some(r_doc), Some(res_doc)) => r_doc == res_doc,
        _ => true,
    }
}

fn parse_numeric_revision(rev: Option<&str>) -> Option<u64> {
    rev?.trim().parse::<u64>().ok()
}

fn extract_top_level_document_key(parsed: &Value) -> Option<String> {
    let obj = parsed.as_object()?;
    if obj.get("workbook").is_some_and(Value::is_object) {
        return Some("slot:workbook".into());
    }
    if let Some(explicit) =
        non_empty_str(parsed, "documentKey").or_else(|| non_empty_str(parsed, "document_key"))
    {
        if explicit.starts_with("slot:") || explicit.starts_with("document:") {
            return Some(explicit.to_string());
        }
        return Some(format!("document:{explicit}"));
    }
    if let Some(doc_id) = obj
        .get("document")
        .and_then(|d| non_empty_str(d, "id"))
        .or_else(|| non_empty_str(parsed, "documentId"))
        .or_else(|| non_empty_str(parsed, "document_id"))
        .or_else(|| non_empty_str(parsed, "docId"))
        .or_else(|| non_empty_str(parsed, "doc_id"))
        .or_else(|| non_empty_str(parsed, "sceneId"))
        .or_else(|| non_empty_str(parsed, "scene_id"))
        .or_else(|| non_empty_str(parsed, "noteId"))
        .or_else(|| non_empty_str(parsed, "note_id"))
        .or_else(|| non_empty_str(parsed, "entityId"))
        .or_else(|| non_empty_str(parsed, "entity_id"))
        .or_else(|| non_empty_str(parsed, "fileId"))
        .or_else(|| non_empty_str(parsed, "file_id"))
    {
        return Some(format!("document:{doc_id}"));
    }
    None
}

fn extract_nested_document_key_from_json(parsed: &Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    let obj = parsed.as_object()?;
    if depth > 0 {
        let found = extract_top_level_document_key(parsed);
        if found.is_some() {
            return found;
        }
    }
    for key in [
        "payload",
        "document",
        "content",
        "snapshot",
        "scene",
        "localStorage",
    ] {
        let nested_found = match obj.get(key) {
            Some(Value::String(raw)) => serde_json::from_str::<Value>(raw)
                .ok()
                .and_then(|nested| extract_nested_document_key_from_json(&nested, depth + 1)),
            Some(nested) if nested.is_object() => {
                extract_nested_document_key_from_json(nested, depth + 1)
            }
            _ => None,
        };
        if let Some(found) = nested_found {
            return Some(found);
        }
    }
    None
}

/// Shared document-key contract matching `browser-controller-app-cutover.mjs`:
/// Univer workbooks bind to `"slot:workbook"` and per-document Apps bind to `"document:<id>"`.
///
/// Precedence is strictly:
/// 1. Operation-level target identity directly on `params` (explicit document keys, then `params.id`).
/// 2. Nested payload/content JSON inside `params` ONLY when the operation supplied no top-level target.
///
/// Backend response metadata (`_value`) is never consulted so response IDs cannot redirect the watermark.
fn extract_document_key_from_call(method: &str, params: &Value, _value: &Value) -> Option<String> {
    if method == "save_workbook"
        || params
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.ends_with(".univer.json"))
    {
        return Some("slot:workbook".into());
    }
    extract_top_level_document_key(params)
        .or_else(|| non_empty_str(params, "id").map(|id| format!("document:{id}")))
        .or_else(|| extract_nested_document_key_from_json(params, 0))
}

fn receipt_matches_resolved_content(receipt: &Value, resolved: &Value) -> bool {
    let Some(res_sha) = non_empty_str(resolved, "sha256") else {
        return false;
    };
    if non_empty_str(receipt, "sha256") == Some(res_sha) {
        return true;
    }
    let res_semantics: Vec<&str> = resolved
        .get("semanticDigests")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if res_semantics.is_empty() {
        return false;
    }
    receipt
        .get("semanticDigests")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|digest| res_semantics.contains(&digest))
}

/// Validates every host-local `Saved` resolution against all kernel-recorded and peer-host
/// save receipts for the same `(installation/origin, documentKey)` slot. Prevents one Room
/// controller from passing Begin/Verify/CommitStop against a locally cached save A after
/// another Room controller saved revision B to the same shared installation slot.
fn validate_cross_host_saved_resolutions(
    hosts: &[Value],
    all_receipts: &[Value],
    blockers: &mut Vec<Value>,
) {
    for host in hosts {
        let host_scope = non_empty_str(host, "scope").unwrap_or("");
        let Some(saved_resolutions) = host
            .get("result")
            .and_then(|r| r.get("savedResolutions"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for resolved in saved_resolutions {
            let item_id = non_empty_str(resolved, "itemId").unwrap_or("unknown");
            let resolved_receipt_id = non_empty_str(resolved, "saveReceiptId");
            let resolved_revision = non_empty_str(resolved, "savedRevision");
            let matching: Vec<&Value> = all_receipts
                .iter()
                .filter(|receipt| receipt_matches_resolved_scope(receipt, resolved))
                .collect();
            let resolved_receipt = resolved_receipt_id.and_then(|rid| {
                matching
                    .iter()
                    .copied()
                    .find(|receipt| non_empty_str(receipt, "saveReceiptId") == Some(rid))
            });
            let resolved_backend_seq = resolved_receipt
                .and_then(|receipt| receipt.get("backendCommitSeq"))
                .and_then(Value::as_u64);
            let resolved_seq = resolved_receipt
                .and_then(|receipt| receipt.get("recordedSeq"))
                .and_then(Value::as_u64);
            let resolved_at = resolved_receipt
                .and_then(|receipt| receipt.get("recordedAtMs"))
                .and_then(Value::as_u64)
                .or_else(|| resolved.get("recordedAtMs").and_then(Value::as_u64))
                .unwrap_or(0);
            let resolved_rev_num = parse_numeric_revision(resolved_revision);

            let superseding = matching.iter().copied().find(|other| {
                let other_id = non_empty_str(other, "saveReceiptId");
                if resolved_receipt_id.is_some() && other_id == resolved_receipt_id {
                    return false;
                }
                let other_backend_seq = other.get("backendCommitSeq").and_then(Value::as_u64);
                let other_seq = other.get("recordedSeq").and_then(Value::as_u64);
                let other_at = other
                    .get("recordedAtMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let other_scope = non_empty_str(other, "scope").unwrap_or("");
                let other_rev = non_empty_str(other, "savedRevision");
                let other_rev_num = parse_numeric_revision(other_rev);
                let same_revision = resolved_revision.is_some() && other_rev == resolved_revision;
                let same_content = receipt_matches_resolved_content(other, resolved);
                // A backend-commit watermark anchored to the exact same backendCommitSeq and
                // revision as `resolved` represents the same commit rather than a conflict.
                if other.get("backendWatermark") == Some(&Value::Bool(true))
                    && other_backend_seq.is_some()
                    && other_backend_seq == resolved_backend_seq
                    && same_revision
                {
                    return false;
                }

                // 1. Authoritative backend revision order (e.g., Univer numeric workbook version):
                //    even if Room A's reply for rev 1 arrived AFTER Room B's reply for rev 2,
                //    rev 2 > rev 1 unconditionally supersedes rev 1.
                if let (Some(o_num), Some(r_num)) = (other_rev_num, resolved_rev_num) {
                    if o_num > r_num {
                        return true;
                    }
                    if o_num < r_num {
                        return false;
                    }
                    return !same_content;
                }

                // 2. Kernel backend-commit completion order (anchored before controller Respond
                //    delivery so delayed controller replies cannot invert commit order).
                if let (Some(o_bseq), Some(r_bseq)) = (other_backend_seq, resolved_backend_seq) {
                    if o_bseq > r_bseq {
                        return !(same_revision && same_content);
                    }
                    if o_bseq < r_bseq {
                        return false;
                    }
                    return !(same_revision && same_content);
                }

                // 3. Fallback for non-numeric, unanchored receipts: compare recordedSeq / wall
                //    clock and fail closed on any cross-host divergence.
                if let Some(o_seq) = other_seq {
                    match resolved_seq {
                        Some(r_seq) if o_seq > r_seq => return !(same_revision && same_content),
                        None => return !(same_revision && same_content),
                        _ => return false,
                    }
                }
                if other_at > resolved_at {
                    return !(same_revision && same_content);
                }
                let possibly_newer_or_concurrent =
                    other_at == 0 || resolved_at == 0 || other_at >= resolved_at;
                other_scope != host_scope
                    && possibly_newer_or_concurrent
                    && !(same_revision && same_content)
            });

            if let Some(current) = superseding {
                blockers.push(json!({
                    "kind": "saved_resolution_superseded",
                    "scope": host_scope,
                    "itemId": item_id,
                    "installation": non_empty_str(resolved, "installation"),
                    "documentKey": non_empty_str(resolved, "documentKey"),
                    "saveReceiptId": resolved_receipt_id,
                    "currentSaveReceiptId": non_empty_str(current, "saveReceiptId"),
                    "currentSavedRevision": non_empty_str(current, "savedRevision"),
                    "message": format!(
                        "Saved draft resolution for {} was superseded by a newer or conflicting backend save ({}) on the same installation slot",
                        item_id,
                        non_empty_str(current, "savedRevision").unwrap_or("unknown"),
                    ),
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::sync::Mutex;

    use super::*;
    use crate::app::DaemonApp;
    use crate::config::DaemonConfig;
    use crate::local::{
        AppTabCutoverBarrierAction, AppTabCutoverBarrierRequest, KernelConnectionClass,
        LocalDaemonRequest,
    };
    use crate::runtime::command::KernelCommand;
    use crate::runtime::router::CommandRouter;

    #[tokio::test]
    async fn cutover_barrier_fences_admission_fails_closed_before_begin_and_enforces_owner_gate() {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);

        // Non-owner terminal must be refused.
        let verify_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            operation_id: Some("cutover-op-main".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut stranger_cmd =
            KernelCommand::from_local_request("cutover-stranger", None, None, &verify_req);
        stranger_cmd.caller = stranger_cmd
            .caller
            .with_connection_class(KernelConnectionClass::Terminal);
        stranger_cmd.caller.user_id = Some("stranger".into());
        let refused = router
            .dispatch(stranger_cmd, verify_req.clone())
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("Only the local host or kernel owner"),
            "unexpected refusal: {refused}"
        );

        // Host caller: Verify before Begin fails closed with cutover_not_started.
        let mut host_verify =
            KernelCommand::from_local_request("cutover-host-verify-0", None, None, &verify_req);
        host_verify.caller = host_verify
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let before_begin = router
            .dispatch(host_verify, verify_req.clone())
            .await
            .unwrap();
        match before_begin {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_not_started"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Room Respond save receipts recorded on the kernel surface directly in Verify state.
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt(
                "room-sess-1",
                json!({
                    "saveReceiptId": "ctrl-save:t-univer:call-1:3",
                    "savedRevision": "3",
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "targetId": "t-univer",
                    "method": "save_workbook"
                }),
            );

        // Begin -> admission fenced -> Verify ready (mints handoffToken & surfaces saveReceipts).
        let begin_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Begin,
            operation_id: Some("cutover-op-main".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut host_begin =
            KernelCommand::from_local_request("cutover-host-begin", None, None, &begin_req);
        host_begin.caller = host_begin
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let begun = router.dispatch(host_begin, begin_req).await.unwrap();
        match begun {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["admissionClosed"], json!(true));
                assert_eq!(state["operationId"], json!("cutover-op-main"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let mut host_verify_2 =
            KernelCommand::from_local_request("cutover-host-verify-1", None, None, &verify_req);
        host_verify_2.caller = host_verify_2
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let verified = router
            .dispatch(host_verify_2, verify_req.clone())
            .await
            .unwrap();
        let handoff_token = match verified {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(ready);
                assert!(blockers.is_empty());
                assert_eq!(state["operationId"], json!("cutover-op-main"));
                let receipts = state["saveReceipts"].as_array().unwrap();
                assert!(receipts
                    .iter()
                    .any(|r| r["saveReceiptId"] == json!("ctrl-save:t-univer:call-1:3")));
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected response: {other:?}"),
        };
        assert!(handoff_token.starts_with("cutover-handoff-"));

        // Deterministic stop-handoff guard: once Verify returns ready: true, an Abort without
        // the minted handoffToken MUST be refused and MUST NOT release the active fence.
        let unauthed_post_verify_abort =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("cutover-op-main".into()),
                handoff_token: None,
                resolution: None,
            });
        let mut cmd_unauthed_abort = KernelCommand::from_local_request(
            "cutover-post-verify-abort-unauthed",
            None,
            None,
            &unauthed_post_verify_abort,
        );
        cmd_unauthed_abort.caller = cmd_unauthed_abort
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router
            .dispatch(cmd_unauthed_abort, unauthed_post_verify_abort)
            .await
            .unwrap()
        {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
                assert_eq!(state["ignored"], json!(true));
                assert_eq!(state["admissionClosed"], json!(true));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(router.runtime_state_for_tests().is_app_tab_cutover_active());

        // Expiring the Begin lease automatically reopens admission and makes Verify fail closed.
        router
            .runtime_state_for_tests()
            .set_app_tab_cutover_lease(Some(AppTabCutoverLease {
                operation_id: "cutover-op-expired".into(),
                expires_at: Instant::now() - Duration::from_secs(1),
                verified_handoff_token: None,
                committed_for_shutdown: false,
            }));
        assert!(
            !router.runtime_state_for_tests().is_app_tab_cutover_active(),
            "expired cutover lease must automatically reopen admission"
        );
        // Verify Room worker wire serialization carries operation_id and lease_ttl_ms for Begin/Verify/Abort.
        let begin_wire = RoomBrowserControllerCommand::AppView {
            request: BrowserAppViewRequest::CutoverBegin {
                operation_id: "cutover-op-room-1".into(),
                lease_ttl_ms: 300_000,
            },
        };
        let encoded = serde_json::to_vec(&begin_wire).unwrap();
        let decoded: RoomBrowserControllerCommand = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, begin_wire);
        if let RoomBrowserControllerCommand::AppView { request } = decoded {
            assert_eq!(request.method(), "browser.app.cutover.begin");
            assert_eq!(request.params()["operation_id"], json!("cutover-op-room-1"));
            assert_eq!(request.params()["lease_ttl_ms"], json!(300_000));
        } else {
            panic!("expected AppView command");
        }
        let mut host_verify_expired =
            KernelCommand::from_local_request("cutover-host-verify-exp", None, None, &verify_req);
        host_verify_expired.caller = host_verify_expired
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let after_expiry = router
            .dispatch(host_verify_expired, verify_req)
            .await
            .unwrap();
        match after_expiry {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_not_started"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Resolve without payload fails with invalid_request; Resolve with unknown item fails cleanly.
        let bad_resolve_req =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: None,
            });
        let mut host_bad_resolve = KernelCommand::from_local_request(
            "cutover-host-resolve-bad",
            None,
            None,
            &bad_resolve_req,
        );
        host_bad_resolve.caller = host_bad_resolve
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        assert!(router
            .dispatch(host_bad_resolve, bad_resolve_req)
            .await
            .is_err());

        // Resolve without target host scope MUST fail closed with invalid_request.
        let unscoped_resolve_req =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "itemId": "profile-draft:missing:id:0000",
                    "kind": "discarded",
                })),
            });
        let mut host_unscoped_resolve = KernelCommand::from_local_request(
            "cutover-host-resolve-unscoped",
            None,
            None,
            &unscoped_resolve_req,
        );
        host_unscoped_resolve.caller = host_unscoped_resolve
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let unscoped_err = router
            .dispatch(host_unscoped_resolve, unscoped_resolve_req)
            .await
            .unwrap_err();
        assert!(
            unscoped_err.to_string().contains("scope"),
            "unexpected unscoped resolve error: {unscoped_err}"
        );

        let unknown_resolve_req =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "scope": "profile:missing",
                    "itemId": "profile-draft:missing:id:0000",
                    "kind": "discarded",
                    "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                    "_authenticatedOwner": "spoofed-attacker"
                })),
            });
        let mut host_unknown_resolve = KernelCommand::from_local_request(
            "cutover-host-resolve-unknown",
            None,
            None,
            &unknown_resolve_req,
        );
        host_unknown_resolve.caller = host_unknown_resolve
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let unknown_err = router
            .dispatch(host_unknown_resolve, unknown_resolve_req)
            .await
            .unwrap_err();
        assert!(
            unknown_err.to_string().contains("No browser host owns"),
            "unexpected resolve error: {unknown_err}"
        );

        let abort_req = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Abort,
            operation_id: Some("cutover-op-expired".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut host_abort =
            KernelCommand::from_local_request("cutover-host-abort", None, None, &abort_req);
        host_abort.caller = host_abort
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let aborted = router.dispatch(host_abort, abort_req).await.unwrap();
        match aborted {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["admissionClosed"], json!(false));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Stale Abort arriving after a new Begin (or Abort without operation_id) must NOT release
        // the replacement operation's fence.
        let begin_replacement =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("cutover-op-new".into()),
                handoff_token: None,
                resolution: None,
            });
        let mut host_begin_new = KernelCommand::from_local_request(
            "cutover-host-begin-new",
            None,
            None,
            &begin_replacement,
        );
        host_begin_new.caller = host_begin_new
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        router
            .dispatch(host_begin_new, begin_replacement)
            .await
            .unwrap();

        for (req_id, stale_op) in [
            ("cutover-stale-abort", Some("cutover-op-old".to_string())),
            ("cutover-missing-op-abort", None),
        ] {
            let stale_abort =
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Abort,
                    operation_id: stale_op,
                    handoff_token: None,
                    resolution: None,
                });
            let mut cmd = KernelCommand::from_local_request(req_id, None, None, &stale_abort);
            cmd.caller = cmd
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            match router.dispatch(cmd, stale_abort).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    assert!(!ready);
                    assert_eq!(blockers[0]["kind"], json!("cutover_operation_mismatch"));
                    assert_eq!(state["ignored"], json!(true));
                    assert_eq!(state["admissionClosed"], json!(true));
                    assert_eq!(state["operationId"], json!("cutover-op-new"));
                }
                other => panic!("unexpected response: {other:?}"),
            }
            assert!(router.runtime_state_for_tests().is_app_tab_cutover_active());
        }

        // Abort queued behind Verify cannot release the verified fence between Verify returning
        // and service stop; only an Abort carrying the minted handoffToken can release it.
        let verify_new = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            operation_id: Some("cutover-op-new".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut host_verify_new =
            KernelCommand::from_local_request("cutover-host-verify-new", None, None, &verify_new);
        host_verify_new.caller = host_verify_new
            .caller
            .with_connection_class(KernelConnectionClass::Host);

        let queued_abort_no_token =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("cutover-op-new".into()),
                handoff_token: None,
                resolution: None,
            });
        let mut host_queued_abort = KernelCommand::from_local_request(
            "cutover-host-abort-queued",
            None,
            None,
            &queued_abort_no_token,
        );
        host_queued_abort.caller = host_queued_abort
            .caller
            .with_connection_class(KernelConnectionClass::Host);

        let lock = router
            .runtime_state_for_tests()
            .owned
            .app_tab_cutover_op_lock
            .clone();
        let held = lock.lock().await;
        let verify_task = tokio::spawn({
            let router = router.clone();
            async move { router.dispatch(host_verify_new, verify_new).await }
        });
        tokio::task::yield_now().await;
        let abort_task = tokio::spawn({
            let router = router.clone();
            async move {
                router
                    .dispatch(host_queued_abort, queued_abort_no_token)
                    .await
            }
        });
        tokio::task::yield_now().await;
        drop(held);
        let verified_res = verify_task.await.unwrap().unwrap();
        let queued_abort_res = abort_task.await.unwrap().unwrap();
        let verified_token = match verified_res {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                if ready {
                    assert_eq!(state["admissionClosed"], json!(true));
                    state["handoffToken"].as_str().map(ToOwned::to_owned)
                } else {
                    None
                }
            }
            other => panic!("unexpected response: {other:?}"),
        };
        if let Some(tok) = verified_token {
            // Verify ran first and sealed stop-handoff: queued Abort without handoffToken MUST be refused.
            match queued_abort_res {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    assert!(!ready);
                    assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
                    assert_eq!(state["admissionClosed"], json!(true));
                }
                other => panic!("unexpected response: {other:?}"),
            }
            assert!(router.runtime_state_for_tests().is_app_tab_cutover_active());

            // Racing Begin during verified stop-handoff is also refused.
            let racing_begin =
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Begin,
                    operation_id: Some("cutover-op-racer".into()),
                    handoff_token: None,
                    resolution: None,
                });
            let mut cmd_racer =
                KernelCommand::from_local_request("cutover-racer", None, None, &racing_begin);
            cmd_racer.caller = cmd_racer
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            match router.dispatch(cmd_racer, racing_begin).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    assert!(!ready);
                    assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_active"));
                    assert_eq!(state["admissionClosed"], json!(true));
                }
                other => panic!("unexpected response: {other:?}"),
            }

            // Authorized Abort carrying matching operation_id + handoffToken cleanly releases the fence.
            let auth_abort =
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Abort,
                    operation_id: Some("cutover-op-new".into()),
                    handoff_token: Some(tok),
                    resolution: None,
                });
            let mut cmd_auth =
                KernelCommand::from_local_request("cutover-auth-abort", None, None, &auth_abort);
            cmd_auth.caller = cmd_auth
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            match router.dispatch(cmd_auth, auth_abort).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                    assert!(ready);
                    assert_eq!(state["admissionClosed"], json!(false));
                }
                other => panic!("unexpected response: {other:?}"),
            }
            assert!(!router.runtime_state_for_tests().is_app_tab_cutover_active());
        }

        // CommitStop consumes a live verified operation, triggers graceful shutdown notification,
        // and blocks subsequent Abort/Begin from reopening edits while shutting down.
        let begin_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Begin,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut cmd_begin_c =
            KernelCommand::from_local_request("cutover-begin-commit", None, None, &begin_commit);
        cmd_begin_c.caller = cmd_begin_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        router.dispatch(cmd_begin_c, begin_commit).await.unwrap();

        let verify_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::Verify,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: None,
            resolution: None,
        });
        let mut cmd_verify_c =
            KernelCommand::from_local_request("cutover-verify-commit", None, None, &verify_commit);
        cmd_verify_c.caller = cmd_verify_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        let commit_token = match router.dispatch(cmd_verify_c, verify_commit).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected response: {other:?}"),
        };

        // Wrong handoffToken is refused without triggering shutdown.
        let bad_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::CommitStop,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: Some("wrong-token".into()),
            resolution: None,
        });
        let mut cmd_bad_c =
            KernelCommand::from_local_request("cutover-bad-commit", None, None, &bad_commit);
        cmd_bad_c.caller = cmd_bad_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router.dispatch(cmd_bad_c, bad_commit).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(state["committed"], json!(false));
                assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Matching (operation_id, handoffToken) consumes the verified operation and notifies shutdown.
        let shutdown_notify = router.runtime_state_for_tests().cutover_shutdown_notify();
        let shutdown_wait = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(2), shutdown_notify.notified())
                .await
                .is_ok()
        });
        let good_commit = LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
            action: AppTabCutoverBarrierAction::CommitStop,
            operation_id: Some("cutover-op-commit".into()),
            handoff_token: Some(commit_token.clone()),
            resolution: None,
        });
        let mut cmd_good_c =
            KernelCommand::from_local_request("cutover-good-commit", None, None, &good_commit);
        cmd_good_c.caller = cmd_good_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router.dispatch(cmd_good_c, good_commit).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["committed"], json!(true));
                assert_eq!(state["admissionClosed"], json!(true));
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(
            shutdown_wait.await.unwrap(),
            "CommitStop must trigger graceful kernel shutdown while fence is held"
        );

        // Once shutdown is committed, even an Abort with the matching handoffToken is refused.
        let post_commit_abort =
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("cutover-op-commit".into()),
                handoff_token: Some(commit_token),
                resolution: None,
            });
        let mut cmd_post_c = KernelCommand::from_local_request(
            "cutover-post-commit-abort",
            None,
            None,
            &post_commit_abort,
        );
        cmd_post_c.caller = cmd_post_c
            .caller
            .with_connection_class(KernelConnectionClass::Host);
        match router
            .dispatch(cmd_post_c, post_commit_abort)
            .await
            .unwrap()
        {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_shutdown_committed"));
                assert_eq!(state["admissionClosed"], json!(true));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn cutover_resolve_routes_only_to_approved_room_scope_with_identical_draft_ids() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use chariox_relay::protocol::{DaemonRegistration, RelayEnvelope};
        use chariox_relay::{RelayConfig, RelayServer};
        use futures_util::{SinkExt, StreamExt};
        use tokio::sync::oneshot;
        use tokio_tungstenite::{connect_async, tungstenite::Message};

        use crate::session::CreateSessionRequest;
        use crate::slice::{
            CreateSliceInput, SliceBackendKind, SliceDisplayBackend, SliceDisplayMode,
            SliceRelayEndpoint, SliceStatus,
        };
        use crate::transport::relay_crypto;
        use crate::transport::relay_peer::{
            RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
        };
        use crate::transport::room_browser_controller::{
            RoomBrowserControllerCommand, RoomBrowserControllerResult,
        };

        let workspace = crate::test_support::TestWorktree::new("cutover-room-scope");
        let server = Arc::new(RelayServer::new(RelayConfig {
            host: "127.0.0.1".into(),
            port: 0,
            shared_token: Some("cutover-scope-token".into()),
        }));
        let listener = server.bind_listener().await.unwrap();
        let addr = listener.local_addr().unwrap();
        let registry = server.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });

        let shared_item_id =
            "profile-draft:univer:localstorage:univer:chariox.univer.draft:1111222233334444";
        let shared_sha = "1111222233334444555566667777888899990000aaaabbbbccccddddeeeeffff";

        struct FakeRoomWorker {
            daemon_id: String,
            machine_id: String,
            resolved: Arc<AtomicBool>,
            admission_closed: Arc<AtomicBool>,
            resolve_calls: Arc<AtomicUsize>,
            abort_calls: Arc<AtomicUsize>,
            begin_delay_ms: Arc<AtomicU64>,
            verify_delay_ms: Arc<AtomicU64>,
            lease_ttl_ms: Arc<AtomicU64>,
            verify_calls: Arc<AtomicUsize>,
            navigated: Arc<AtomicBool>,
            saved_resolutions: Arc<std::sync::Mutex<Vec<Value>>>,
            save_receipts: Arc<std::sync::Mutex<Vec<Value>>>,
            stop: oneshot::Sender<()>,
            task: tokio::task::JoinHandle<()>,
        }

        async fn spawn_room_worker(
            addr: std::net::SocketAddr,
            daemon_id: &str,
            machine_id: &str,
            item_id: &'static str,
            sha: &'static str,
            registry: Arc<tokio::sync::RwLock<chariox_relay::server::RelayRegistry>>,
        ) -> FakeRoomWorker {
            let worker_config = DaemonConfig::for_tests();
            let private_key = worker_config.relay_private_key.clone();
            let public_key = worker_config.relay_public_key.clone();
            let resolved = Arc::new(AtomicBool::new(false));
            let admission_closed = Arc::new(AtomicBool::new(true));
            let resolve_calls = Arc::new(AtomicUsize::new(0));
            let abort_calls = Arc::new(AtomicUsize::new(0));
            let begin_delay_ms = Arc::new(AtomicU64::new(0));
            let verify_delay_ms = Arc::new(AtomicU64::new(0));
            let lease_ttl_ms = Arc::new(AtomicU64::new(0));
            let verify_calls = Arc::new(AtomicUsize::new(0));
            let navigated = Arc::new(AtomicBool::new(false));
            let lease_expires_at: Arc<std::sync::Mutex<Option<Instant>>> =
                Arc::new(std::sync::Mutex::new(None));
            let saved_resolutions = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
            let save_receipts = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
            let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
            let resolved_c = resolved.clone();
            let admission_c = admission_closed.clone();
            let calls_c = resolve_calls.clone();
            let aborts_c = abort_calls.clone();
            let delay_c = begin_delay_ms.clone();
            let verify_delay_c = verify_delay_ms.clone();
            let lease_ttl_c = lease_ttl_ms.clone();
            let verify_calls_c = verify_calls.clone();
            let navigated_c = navigated.clone();
            let lease_exp_c = lease_expires_at.clone();
            let saved_res_c = saved_resolutions.clone();
            let save_rec_c = save_receipts.clone();
            let did = daemon_id.to_string();
            let mid = machine_id.to_string();
            let task = tokio::spawn(async move {
                let relay_url = format!("ws://{addr}");
                let (mut socket, handshake) = connect_async(&relay_url).await.unwrap();
                let registration = DaemonRegistration {
                    auth_token: "cutover-scope-token".into(),
                    daemon_id: did.clone(),
                    machine_id: mid.clone(),
                    machine_alias: None,
                    os_name: Some("linux".into()),
                    kernel_started_at_ms: crate::session::unix_epoch_ms(),
                    daemon_alias: None,
                    kernel_alias: None,
                    public_key,
                    capabilities: vec!["kernel_websocket".into(), "relay_peer_transport".into()],
                    available_providers: vec!["managed-dev-stub".into()],
                    provider_accounts: Vec::new(),
                    accepting_remote_leases: true,
                    leased_agent_count: 0,
                    local_session_count: 0,
                    local_protocol: Some(
                        chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                    ),
                };
                socket
                    .send(Message::Text(
                        serde_json::to_string(
                            &crate::transport::relay_socket_connect::daemon_register(
                                &relay_url,
                                &handshake,
                                registration,
                                &private_key,
                            )
                            .unwrap(),
                        )
                        .unwrap()
                        .into(),
                    ))
                    .await
                    .unwrap();
                loop {
                    tokio::select! {
                        _ = &mut stop_rx => {
                            let _ = socket.close(None).await;
                            break;
                        }
                        msg = socket.next() => {
                            let Some(Ok(Message::Text(text))) = msg else { continue; };
                            let Ok(RelayEnvelope::DaemonIncomingPeerRequest {
                                relay_request_id,
                                encrypted_request,
                                ..
                            }) = serde_json::from_str::<RelayEnvelope>(&text) else {
                                continue;
                            };
                            let decrypted = relay_crypto::decrypt_payload_for_private_key(
                                &private_key,
                                &encrypted_request,
                            )
                            .unwrap();
                            let peer_req: RelayPeerRequest =
                                serde_json::from_slice(&decrypted.plaintext).unwrap();
                            let peer_resp = match peer_req {
                                RelayPeerRequest::Ping { value } => RelayPeerResponse::Pong {
                                    value,
                                    daemon_id: did.clone(),
                                    relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
                                },
                                RelayPeerRequest::RoomBrowserController {
                                    session_id,
                                    slice_id,
                                    command: RoomBrowserControllerCommand::AppView { request },
                                } => {
                                    let val = match request {
                                        BrowserAppViewRequest::CutoverBegin { .. }
                                        | BrowserAppViewRequest::CutoverVerify { .. } => {
                                            let is_begin = matches!(
                                                request,
                                                BrowserAppViewRequest::CutoverBegin { .. }
                                            );
                                            let ttl = lease_ttl_c.load(Ordering::SeqCst);
                                            let mut reported_remaining_ms = 290_000u64;
                                            if is_begin {
                                                let delay = delay_c.load(Ordering::SeqCst);
                                                if delay > 0 {
                                                    tokio::time::sleep(Duration::from_millis(delay)).await;
                                                }
                                                if ttl > 0 {
                                                    *lease_exp_c.lock().unwrap() =
                                                        Some(Instant::now() + Duration::from_millis(ttl));
                                                    reported_remaining_ms = ttl;
                                                }
                                            } else {
                                                verify_calls_c.fetch_add(1, Ordering::SeqCst);
                                                let vdelay = verify_delay_c.load(Ordering::SeqCst);
                                                if vdelay > 0 {
                                                    tokio::time::sleep(Duration::from_millis(vdelay)).await;
                                                }
                                                if ttl > 0 {
                                                    let mut exp = lease_exp_c.lock().unwrap();
                                                    let expired = exp
                                                        .is_none_or(|deadline| Instant::now() >= deadline);
                                                    if expired {
                                                        admission_c.store(false, Ordering::SeqCst);
                                                        reported_remaining_ms = 0;
                                                    } else {
                                                        *exp = Some(
                                                            Instant::now() + Duration::from_millis(ttl),
                                                        );
                                                        reported_remaining_ms = ttl;
                                                    }
                                                }
                                            }
                                            let fenced = admission_c.load(Ordering::SeqCst);
                                            if !fenced {
                                                json!({
                                                    "ready": false,
                                                    "admissionClosed": false,
                                                    "blockers": [{ "kind": "cutover_not_started", "message": "controller restarted" }],
                                                })
                                            } else if !is_begin && navigated_c.load(Ordering::SeqCst) {
                                                json!({
                                                    "ready": false,
                                                    "admissionClosed": true,
                                                    "leaseRemainingMs": reported_remaining_ms,
                                                    "blockers": [{
                                                        "kind": "tab_navigated",
                                                        "message": "App Tab navigated to a new document after cutover capture",
                                                    }],
                                                })
                                            } else if resolved_c.load(Ordering::SeqCst) {
                                                let saved_res = saved_res_c.lock().unwrap().clone();
                                                let save_recs = save_rec_c.lock().unwrap().clone();
                                                json!({
                                                    "ready": true,
                                                    "admissionClosed": true,
                                                    "leaseRemainingMs": reported_remaining_ms,
                                                    "blockers": [],
                                                    "saveReceipts": save_recs,
                                                    "savedResolutions": saved_res,
                                                })
                                            } else {
                                                let save_recs = save_rec_c.lock().unwrap().clone();
                                                json!({
                                                    "ready": false,
                                                    "admissionClosed": true,
                                                    "leaseRemainingMs": reported_remaining_ms,
                                                    "saveReceipts": save_recs,
                                                    "savedResolutions": [],
                                                    "blockers": [{
                                                        "kind": "profile_draft",
                                                        "itemId": item_id,
                                                        "baseRevision": "9",
                                                        "sha256": sha,
                                                        "message": "identical profile draft",
                                                    }],
                                                })
                                            }
                                        }
                                        BrowserAppViewRequest::CutoverResolve { .. } => {
                                            calls_c.fetch_add(1, Ordering::SeqCst);
                                            resolved_c.store(true, Ordering::SeqCst);
                                            json!({ "itemId": item_id, "kind": "discarded", "sha256": sha })
                                        }
                                        BrowserAppViewRequest::CutoverAbort { .. } => {
                                            aborts_c.fetch_add(1, Ordering::SeqCst);
                                            admission_c.store(false, Ordering::SeqCst);
                                            json!({ "aborted": true, "admissionClosed": false })
                                        }
                                        other => panic!("unexpected app view request: {other:?}"),
                                    };
                                    RelayPeerResponse::RoomBrowserController {
                                        session_id,
                                        slice_id,
                                        result: RoomBrowserControllerResult::AppView { result: Some(val) },
                                    }
                                }
                                other => panic!("unexpected peer request: {other:?}"),
                            };
                            let encrypted_response = Some(
                                relay_crypto::encrypt_payload_for_peer(
                                    &private_key,
                                    &decrypted.sender_public_key,
                                    &serde_json::to_vec(&peer_resp).unwrap(),
                                )
                                .unwrap(),
                            );
                            socket
                                .send(Message::Text(
                                    serde_json::to_string(&RelayEnvelope::DaemonIncomingPeerResponse {
                                        relay_request_id,
                                        encrypted_response,
                                        error: None,
                                    })
                                    .unwrap()
                                    .into(),
                                ))
                                .await
                                .unwrap();
                        }
                    }
                }
            });
            for _ in 0..80 {
                if registry.read().await.daemon(daemon_id).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                registry.read().await.daemon(daemon_id).is_some(),
                "worker {daemon_id} failed to register with test relay"
            );
            FakeRoomWorker {
                daemon_id: daemon_id.to_string(),
                machine_id: machine_id.to_string(),
                resolved,
                admission_closed,
                resolve_calls,
                abort_calls,
                begin_delay_ms,
                verify_delay_ms,
                lease_ttl_ms,
                verify_calls,
                navigated,
                saved_resolutions,
                save_receipts,
                stop: stop_tx,
                task,
            }
        }

        let worker_a = spawn_room_worker(
            addr,
            "cutover-room-worker-a",
            "cutover-room-machine-a",
            shared_item_id,
            shared_sha,
            registry.clone(),
        )
        .await;
        let worker_b = spawn_room_worker(
            addr,
            "cutover-room-worker-b",
            "cutover-room-machine-b",
            shared_item_id,
            shared_sha,
            registry.clone(),
        )
        .await;

        let mut home_config = DaemonConfig::for_tests();
        home_config.daemon_id = "cutover-room-scope-home".into();
        home_config.relay_url = Some(format!("ws://{addr}"));
        home_config.relay_token = Some("cutover-scope-token".into());
        home_config.relay_request_timeout_ms = 3_000;
        let mut app = DaemonApp::bootstrap(home_config.clone()).unwrap();
        let room_a = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.path().display().to_string(),
                workspace.path().display().to_string(),
            ))
            .unwrap()
            .0;
        let room_b = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                workspace.path().display().to_string(),
                workspace.path().display().to_string(),
            ))
            .unwrap()
            .0;
        let create_slice = |app: &mut DaemonApp, name: &str, worker_id: &str, machine_id: &str| {
            let slice = app
                .slices()
                .create(
                    &home_config.daemon_id,
                    &home_config.host_machine_id,
                    CreateSliceInput {
                        source_slice_ref: None,
                        name: name.into(),
                        backend: SliceBackendKind::LocalDocker,
                        os: "linux".into(),
                        display_mode: SliceDisplayMode::Headed,
                        display_backend: SliceDisplayBackend::default(),
                        workspace_id: None,
                        worktree_id: None,
                        workspace_mount: None,
                        development: None,
                        worker_kernel_ref: Some(worker_id.into()),
                        display_url: None,
                        provider_auth: Vec::new(),
                        from_saved_state: None,
                        now_ms: crate::session::unix_epoch_ms(),
                    },
                )
                .unwrap();
            app.slices()
                .set_relay_endpoint(
                    &slice.id,
                    Some(SliceRelayEndpoint {
                        url: format!("ws://{addr}"),
                        private: false,
                    }),
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
            app.slices()
                .set_worker_presence(
                    &slice.id,
                    Some(worker_id.into()),
                    Some(machine_id.into()),
                    Vec::new(),
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
            slice
        };
        let slice_a = create_slice(
            &mut app,
            "room-a-slice",
            &worker_a.daemon_id,
            &worker_a.machine_id,
        );
        let slice_b = create_slice(
            &mut app,
            "room-b-slice",
            &worker_b.daemon_id,
            &worker_b.machine_id,
        );
        let slices = app.slices().clone();
        let app_arc = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app_arc.clone(), 2);
        let state = router.runtime_state_for_tests();
        state
            .bind_room_environment_slice(
                crate::local::BindRoomEnvironmentSliceRequest {
                    session_id: room_a.id().into(),
                    slice_ref: slice_a.id.clone(),
                },
                room_a.owner_user_id(),
            )
            .unwrap();
        state
            .bind_room_environment_slice(
                crate::local::BindRoomEnvironmentSliceRequest {
                    session_id: room_b.id().into(),
                    slice_ref: slice_b.id.clone(),
                },
                room_b.owner_user_id(),
            )
            .unwrap();
        slices
            .set_status(
                &slice_a.id,
                SliceStatus::Running,
                crate::session::unix_epoch_ms(),
            )
            .unwrap();
        slices
            .set_status(
                &slice_b.id,
                SliceStatus::Running,
                crate::session::unix_epoch_ms(),
            )
            .unwrap();

        let dispatch_host = |id: &str, req: LocalDaemonRequest| {
            let mut cmd = KernelCommand::from_local_request(id, None, None, &req);
            cmd.caller = cmd
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            (cmd, req)
        };

        // 1. Begin reports TWO blockers with identical itemId/sha256 on distinct room scopes.
        let (cmd, req) = dispatch_host(
            "scope-begin",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-room-scope".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let scope_a = format!("room:{}", room_a.id());
        let scope_b = format!("room:{}", room_b.id());
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers.len(), 2);
                assert!(blockers
                    .iter()
                    .any(|b| b["scope"] == json!(scope_a) && b["itemId"] == json!(shared_item_id)));
                assert!(blockers
                    .iter()
                    .any(|b| b["scope"] == json!(scope_b) && b["itemId"] == json!(shared_item_id)));
            }
            other => panic!("unexpected begin response: {other:?}"),
        }

        // 2. Resolve scoped ONLY to room_a dispatches ONLY to worker_a; worker_b stays untouched and holds Verify!
        let (cmd, req) = dispatch_host(
            "scope-resolve-a",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "scope": scope_a,
                    "itemId": shared_item_id,
                    "kind": "discarded",
                    "confirmedItemId": shared_item_id,
                    "revision": "9",
                    "sha256": shared_sha,
                })),
            }),
        );
        router.dispatch(cmd, req).await.unwrap();
        assert_eq!(worker_a.resolve_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            worker_b.resolve_calls.load(Ordering::SeqCst),
            0,
            "resolving room A MUST NOT broadcast to room B even with identical draft IDs"
        );
        assert!(worker_a.resolved.load(Ordering::SeqCst));
        assert!(!worker_b.resolved.load(Ordering::SeqCst));

        let (cmd, req) = dispatch_host(
            "scope-verify-after-a",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-room-scope".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(
                    !ready,
                    "room B must still block Verify until explicitly resolved"
                );
                assert_eq!(blockers.len(), 1);
                assert_eq!(blockers[0]["scope"], json!(scope_b));
            }
            other => panic!("unexpected verify response: {other:?}"),
        }

        // 3. Resolve scoped to room_b clears room_b without touching room_a again, and Verify succeeds!
        let (cmd, req) = dispatch_host(
            "scope-resolve-b",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "scope": scope_b,
                    "itemId": shared_item_id,
                    "kind": "discarded",
                    "confirmedItemId": shared_item_id,
                    "revision": "9",
                    "sha256": shared_sha,
                })),
            }),
        );
        router.dispatch(cmd, req).await.unwrap();
        assert_eq!(worker_a.resolve_calls.load(Ordering::SeqCst), 1);
        assert_eq!(worker_b.resolve_calls.load(Ordering::SeqCst), 1);

        let (cmd, req) = dispatch_host(
            "scope-verify-final",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-room-scope".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(ready);
                assert!(blockers.is_empty());
            }
            other => panic!("unexpected final verify response: {other:?}"),
        }

        // 4. Finding 1: Uncaptured discard without operationId or with a stale operationId MUST be
        //    refused at the kernel boundary without dispatching to any Room controller!
        let (cmd, req) = dispatch_host(
            "scope-resolve-uncap-missing-op",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "scope": scope_a,
                    "itemId": "tab:t-uncap",
                    "kind": "discarded",
                    "acknowledgeCaptureFailure": true,
                    "confirmedItemId": "tab:t-uncap",
                    "confirmedReason": "missing op",
                })),
            }),
        );
        let err = router.dispatch(cmd, req).await.unwrap_err();
        assert!(
            err.to_string().contains("operationId"),
            "unexpected error: {err}"
        );
        assert_eq!(worker_a.resolve_calls.load(Ordering::SeqCst), 1);

        let (cmd, req) = dispatch_host(
            "scope-resolve-uncap-stale-op",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Resolve,
                operation_id: None,
                handoff_token: None,
                resolution: Some(json!({
                    "scope": scope_a,
                    "operationId": "op-stale-expired",
                    "itemId": "tab:t-uncap",
                    "kind": "discarded",
                    "acknowledgeCaptureFailure": true,
                    "confirmedItemId": "tab:t-uncap",
                    "confirmedReason": "stale op",
                })),
            }),
        );
        let err = router.dispatch(cmd, req).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("does not match active cutover operation"),
            "unexpected stale op error: {err}"
        );
        assert_eq!(worker_a.resolve_calls.load(Ordering::SeqCst), 1);

        // 5. Finding 5: Lost successful Verify reply followed by a Room controller restart
        //    (worker_a reports admissionClosed=false):
        //    - First tokenless Abort is refused (cutover_stop_handoff_protected).
        //    - Recovery Verify sees worker_a unfenced -> returns cutover_lease_lost AND clears
        //      verified_handoff_token on the kernel lease!
        //    - Second tokenless Abort succeeds cleanly, releasing the kernel and worker_b!
        worker_a.admission_closed.store(false, Ordering::SeqCst);
        let (cmd, req) = dispatch_host(
            "scope-abort-lost-verify-1",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("op-room-scope".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_stop_handoff_protected"));
            }
            other => panic!("unexpected first abort response: {other:?}"),
        }

        let (cmd, req) = dispatch_host(
            "scope-verify-after-restart",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-room-scope".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert!(blockers
                    .iter()
                    .any(|b| b["kind"] == json!("cutover_lease_lost")));
            }
            other => panic!("unexpected recovery verify response: {other:?}"),
        }

        let (cmd, req) = dispatch_host(
            "scope-abort-lost-verify-2",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("op-room-scope".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready);
                assert_eq!(state["admissionClosed"], json!(false));
            }
            other => panic!("unexpected second abort response: {other:?}"),
        }
        assert!(!router.runtime_state_for_tests().is_app_tab_cutover_active());
        assert_eq!(
            worker_b.abort_calls.load(Ordering::SeqCst),
            1,
            "second tokenless Abort must reach and unfence remaining Room worker B"
        );

        // 6. Review 6154925563 Finding 1: Repeated Begin with the same operationId MUST be
        //    rejected without replacing the capture (both while active and after abort).
        worker_a.admission_closed.store(true, Ordering::SeqCst);
        worker_b.admission_closed.store(true, Ordering::SeqCst);
        worker_a.resolved.store(true, Ordering::SeqCst);
        worker_b.resolved.store(true, Ordering::SeqCst);
        let (cmd, req) = dispatch_host(
            "scope-begin-unique-1",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-room-unique".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, .. } => assert!(ready),
            other => panic!("unexpected unique begin 1 response: {other:?}"),
        }
        let (cmd, req) = dispatch_host(
            "scope-begin-unique-dup",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-room-unique".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert_eq!(blockers[0]["kind"], json!("cutover_operation_id_reused"));
            }
            other => panic!("unexpected duplicate begin response: {other:?}"),
        }

        // 7. Review 6154925563 Finding 2: Two Room controllers sharing one Univer installation
        //    ("inst-univer-shared", "slot:workbook"):
        //    - Room A reconciles its draft against local Save A (rev "1", sha A).
        //    - Room B saves revision B (rev "2", sha B) to the SAME installation without updating
        //      Room A's local receipt cache.
        //    - Both Verify AND CommitStop MUST fail with `saved_resolution_superseded`!
        let sha_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sha_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let receipt_a = json!({
            "saveReceiptId": "ctrl-save:roomA:call1:1",
            "savedRevision": "1",
            "sha256": sha_a,
            "semanticDigests": [sha_a],
            "installation": "inst-univer-shared",
            "origin": "https://univer.room-a.invalid",
            "documentKey": "slot:workbook",
            "recordedAtMs": 1_700_000_001_000u64,
        });
        let receipt_b = json!({
            "saveReceiptId": "ctrl-save:roomB:call2:2",
            "savedRevision": "2",
            "sha256": sha_b,
            "semanticDigests": [sha_b],
            "installation": "inst-univer-shared",
            "origin": "https://univer.room-b.invalid",
            "documentKey": "slot:workbook",
            "recordedAtMs": 1_700_000_002_000u64,
        });
        worker_a
            .save_receipts
            .lock()
            .unwrap()
            .push(receipt_a.clone());
        worker_a.saved_resolutions.lock().unwrap().push(json!({
            "itemId": "tab:univer-a",
            "installation": "inst-univer-shared",
            "origin": "https://univer.room-a.invalid",
            "documentKey": "slot:workbook",
            "sha256": sha_a,
            "semanticDigests": [sha_a],
            "saveReceiptId": "ctrl-save:roomA:call1:1",
            "savedRevision": "1",
            "recordedAtMs": 1_700_000_001_000u64,
        }));
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt(room_a.id(), receipt_a);

        // Before Room B saves B, Verify succeeds and mints a handoffToken.
        let (cmd, req) = dispatch_host(
            "scope-verify-before-room-b-save",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-room-unique".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let handoff_before_b = match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(ready, "Verify should pass while Room A's Save A is current");
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected verify before room B save: {other:?}"),
        };

        // Now Room B saves revision B to the same shared installation slot (Room A's cache still has only A!).
        worker_b
            .save_receipts
            .lock()
            .unwrap()
            .push(receipt_b.clone());
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt(room_b.id(), receipt_b);

        // CommitStop with the earlier handoffToken MUST be rejected because Save B superseded Save A!
        let (cmd, req) = dispatch_host(
            "scope-commit-stop-after-room-b-save",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::CommitStop,
                operation_id: Some("op-room-unique".into()),
                handoff_token: Some(handoff_before_b),
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(
                    !ready,
                    "CommitStop MUST refuse shutdown after Room B superseded Room A's Saved resolution"
                );
                assert_eq!(state["committed"], json!(false));
                assert!(
                    blockers
                        .iter()
                        .any(|b| b["kind"] == json!("saved_resolution_superseded")),
                    "expected saved_resolution_superseded blocker, got: {blockers:?}"
                );
            }
            other => panic!("unexpected commit_stop after room B save: {other:?}"),
        }

        // Verify also reports saved_resolution_superseded AND clears verified_handoff_token!
        let (cmd, req) = dispatch_host(
            "scope-verify-after-room-b-save",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-room-unique".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(!ready);
                assert!(blockers
                    .iter()
                    .any(|b| b["kind"] == json!("saved_resolution_superseded")));
            }
            other => panic!("unexpected verify after room B save: {other:?}"),
        }

        // 8. Review 6155862687 Findings 2 & 3:
        //    - Finding 2: Profile-derived Saved resolution carries the hashed browser origin label
        //      (`univer-origin-label`) in `installation` while live Room save receipts carry the
        //      real installation ID (`inst-univer-profile`) on the SAME deterministic App origin
        //      (`https://app.univer-origin-label.invalid`).
        //    - Finding 3: Out-of-order controller replies: Room B commits rev "2" and its receipt
        //      arrives FIRST (lower recordedSeq), while Room A's delayed receipt for rev "1"
        //      arrives SECOND (higher recordedSeq). Backend revision order (2 > 1) MUST still
        //      supersede Room A's profile-derived Saved resolution on Verify and CommitStop!
        let sha_p1 = "1111111111111111111111111111111111111111111111111111111111111111";
        let sha_p2 = "2222222222222222222222222222222222222222222222222222222222222222";
        let shared_origin = "https://app.univer-origin-label.invalid";
        let receipt_rev2_early = json!({
            "saveReceiptId": "ctrl-save:roomB:rev2-early:2",
            "savedRevision": "2",
            "sha256": sha_p2,
            "semanticDigests": [sha_p2],
            "installation": "inst-univer-profile",
            "origin": shared_origin,
            "documentKey": "slot:workbook",
            "recordedAtMs": 1_700_000_010_000u64,
        });
        let receipt_rev1_delayed = json!({
            "saveReceiptId": "ctrl-save:roomA:rev1-delayed:1",
            "savedRevision": "1",
            "sha256": sha_p1,
            "semanticDigests": [sha_p1],
            "installation": "inst-univer-profile",
            "origin": shared_origin,
            "documentKey": "slot:workbook",
            "recordedAtMs": 1_700_000_011_000u64,
        });
        worker_a.save_receipts.lock().unwrap().clear();
        worker_b.save_receipts.lock().unwrap().clear();
        worker_a.saved_resolutions.lock().unwrap().clear();
        worker_a
            .save_receipts
            .lock()
            .unwrap()
            .push(receipt_rev1_delayed.clone());
        worker_b
            .save_receipts
            .lock()
            .unwrap()
            .push(receipt_rev2_early.clone());
        // Profile-derived resolution carries the hashed browser origin label in `installation`,
        // exactly as produced by `readProfileDraftsFromDisk`.
        worker_a.saved_resolutions.lock().unwrap().push(json!({
            "itemId": "profile-draft:univer-origin-label:localstorage:univer-origin-label:draft:1111",
            "installation": "univer-origin-label",
            "origin": shared_origin,
            "documentKey": "slot:workbook",
            "sha256": sha_p1,
            "semanticDigests": [sha_p1],
            "saveReceiptId": "ctrl-save:roomA:rev1-delayed:1",
            "savedRevision": "1",
            "recordedAtMs": 1_700_000_011_000u64,
        }));
        // Reverse reply arrival order: rev 2 reaches the kernel BEFORE delayed rev 1!
        let bseq_rev1 = router
            .runtime_state_for_tests()
            .next_app_cutover_backend_commit_seq();
        let bseq_rev2 = router
            .runtime_state_for_tests()
            .next_app_cutover_backend_commit_seq();
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt_with_commit_seq(
                room_b.id(),
                receipt_rev2_early,
                Some(bseq_rev2),
            );
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt_with_commit_seq(
                room_a.id(),
                receipt_rev1_delayed,
                Some(bseq_rev1),
            );
        let (cmd, req) = dispatch_host(
            "scope-verify-reverse-profile",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-room-unique".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready, blockers, ..
            } => {
                assert!(
                    !ready,
                    "Verify MUST reject profile-derived rev 1 even when rev 1 reply arrived after rev 2"
                );
                let sup = blockers
                    .iter()
                    .find(|b| b["kind"] == json!("saved_resolution_superseded"))
                    .expect("expected saved_resolution_superseded blocker for profile draft");
                assert_eq!(sup["currentSavedRevision"], json!("2"));
            }
            other => panic!("unexpected reverse-order profile verify response: {other:?}"),
        }

        // 9. Review 6156137868 Finding 3: Atomic CommitStop save-drain + write fence.
        //    Start a fresh verified operation where Room A has a valid Saved resolution for rev 1,
        //    then start an in-flight Room B save (holding the kernel cutover call gate) whose
        //    Respond receipt for rev 2 is still in flight when CommitStop begins.
        //    CommitStop MUST:
        //    - immediately fence any new App view call (`enter_app_view_cutover_call()` -> None),
        //    - drain the in-flight Room B save + receipt recording BEFORE validating shutdown, and
        //    - reject CommitStop with `saved_resolution_superseded` (committed: false, rev "2")!
        let (cmd, req) = dispatch_host(
            "scope-abort-for-atomic-stop",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("op-room-unique".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, .. } => assert!(ready),
            other => panic!("unexpected abort before atomic stop test: {other:?}"),
        }
        worker_a.admission_closed.store(true, Ordering::SeqCst);
        worker_b.admission_closed.store(true, Ordering::SeqCst);
        worker_a.resolved.store(true, Ordering::SeqCst);
        worker_b.resolved.store(true, Ordering::SeqCst);
        worker_a.save_receipts.lock().unwrap().clear();
        worker_b.save_receipts.lock().unwrap().clear();
        worker_a.saved_resolutions.lock().unwrap().clear();
        let sha_atom1 = "3333333333333333333333333333333333333333333333333333333333333333";
        let sha_atom2 = "4444444444444444444444444444444444444444444444444444444444444444";
        let atom_origin = "https://app.atomic-stop.invalid";
        let atom_r1 = json!({
            "saveReceiptId": "ctrl-save:roomA:atom:1",
            "savedRevision": "1",
            "sha256": sha_atom1,
            "semanticDigests": [sha_atom1],
            "installation": "inst-atomic-stop",
            "origin": atom_origin,
            "documentKey": "slot:workbook",
            "recordedAtMs": 1_700_000_020_000u64,
        });
        worker_a.save_receipts.lock().unwrap().push(atom_r1.clone());
        worker_a.saved_resolutions.lock().unwrap().push(json!({
            "itemId": "tab:atomic-a",
            "installation": "inst-atomic-stop",
            "origin": atom_origin,
            "documentKey": "slot:workbook",
            "sha256": sha_atom1,
            "semanticDigests": [sha_atom1],
            "saveReceiptId": "ctrl-save:roomA:atom:1",
            "savedRevision": "1",
            "recordedAtMs": 1_700_000_020_000u64,
        }));
        let atom_bseq1 = router
            .runtime_state_for_tests()
            .next_app_cutover_backend_commit_seq();
        router
            .runtime_state_for_tests()
            .record_app_cutover_backend_commit_watermark(
                room_a.id(),
                "inst-atomic-stop",
                "t-atom-a",
                "save_workbook",
                &json!({ "name": "save-a.univer.json" }),
                &json!({ "version": 1 }),
                atom_bseq1,
            );
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt_with_commit_seq(
                room_a.id(),
                atom_r1,
                Some(atom_bseq1),
            );
        let (cmd, req) = dispatch_host(
            "scope-begin-atomic-stop",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-atomic-stop".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, .. } => assert!(ready),
            other => panic!("unexpected begin atomic stop: {other:?}"),
        }
        let (cmd, req) = dispatch_host(
            "scope-verify-atomic-stop",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-atomic-stop".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let atomic_handoff = match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(
                    ready,
                    "Verify should pass while same-commit rev 1 watermark is current"
                );
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected verify atomic stop: {other:?}"),
        };

        // Hold an in-flight Room B save across CommitStop entry (simulating a lagging Respond reply!).
        let rt_for_inflight = router.runtime_state_for_tests().clone();
        let inflight_guard = rt_for_inflight
            .enter_app_view_cutover_call()
            .expect("call gate must admit in-flight save before CommitStop");
        let room_b_id_clone = room_b.id().to_string();
        let inflight_task = tokio::spawn(async move {
            // Wait until CommitStop has engaged the write fence (new calls refused!).
            for _ in 0..100 {
                if rt_for_inflight.enter_app_view_cutover_call().is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(
                rt_for_inflight.enter_app_view_cutover_call().is_none(),
                "CommitStop MUST fence new App backend calls while draining in-flight saves"
            );
            let bseq2 = rt_for_inflight.next_app_cutover_backend_commit_seq();
            rt_for_inflight.record_app_cutover_backend_commit_watermark(
                &room_b_id_clone,
                "inst-atomic-stop",
                "t-atom-b",
                "save_workbook",
                &json!({ "name": "save-b.univer.json" }),
                &json!({ "version": 2 }),
                bseq2,
            );
            rt_for_inflight.record_app_cutover_save_receipt_with_commit_seq(
                &room_b_id_clone,
                json!({
                    "saveReceiptId": "ctrl-save:roomB:atom:2",
                    "savedRevision": "2",
                    "sha256": sha_atom2,
                    "semanticDigests": [sha_atom2],
                    "installation": "inst-atomic-stop",
                    "origin": atom_origin,
                    "documentKey": "slot:workbook",
                    "recordedAtMs": 1_700_000_021_000u64,
                }),
                Some(bseq2),
            );
            drop(inflight_guard);
        });

        let (cmd, req) = dispatch_host(
            "scope-commit-stop-atomic-drain",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::CommitStop,
                operation_id: Some("op-atomic-stop".into()),
                handoff_token: Some(atomic_handoff.clone()),
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(
                    !ready,
                    "CommitStop MUST drain the lagging in-flight rev 2 save and reject rev 1"
                );
                assert_eq!(state["committed"], json!(false));
                let sup = blockers
                    .iter()
                    .find(|b| b["kind"] == json!("saved_resolution_superseded"))
                    .expect("expected saved_resolution_superseded blocker after draining rev 2");
                assert_eq!(sup["currentSavedRevision"], json!("2"));
            }
            other => panic!("unexpected atomic commit_stop response: {other:?}"),
        }
        inflight_task.await.unwrap();
        // Because CommitStop did NOT commit shutdown, the write fence must be released cleanly!
        assert!(
            router
                .runtime_state_for_tests()
                .enter_app_view_cutover_call()
                .is_some(),
            "failed CommitStop must release the call gate so the user can reconcile"
        );

        // 10. Review 6157020275 Findings 1 & 4:
        //     - Finding 4: Per-document watermark scoping — saving document "doc-B" at rev 8
        //       in `inst-multi-doc` MUST NOT invalidate a valid Saved resolution for "doc-A" at
        //       rev 3 in the same installation; saving "doc-A" at rev 4 DOES invalidate "doc-A".
        //     - Finding 1: User-domain save (`user:owner-1` scope) racing with CommitStop for a
        //       Room that shares `inst-multi-doc` drains atomically through `app_tab_cutover_call_gate`
        //       and invalidates the Room's rev 3 resolution with `saved_resolution_superseded`!
        let (cmd, req) = dispatch_host(
            "scope-abort-for-multidoc",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("op-atomic-stop".into()),
                handoff_token: Some(atomic_handoff),
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, .. } => assert!(ready),
            other => panic!("unexpected abort before multidoc test: {other:?}"),
        }
        worker_a.admission_closed.store(true, Ordering::SeqCst);
        worker_b.admission_closed.store(true, Ordering::SeqCst);
        worker_a.resolved.store(true, Ordering::SeqCst);
        worker_b.resolved.store(true, Ordering::SeqCst);
        worker_a.save_receipts.lock().unwrap().clear();
        worker_b.save_receipts.lock().unwrap().clear();
        worker_a.saved_resolutions.lock().unwrap().clear();

        // 10. Multi-document save watermark isolation + real client-rendered `CallUserAppView`
        // entry point where backend returns a save record ID (`id: "save-4"`) different from the
        // targeted `documentId: "doc-A"`, PLUS concurrent multi-host Begin fan-out verification.
        let store = router
            .runtime_state_for_tests()
            .owned
            .durable_state_store
            .clone();
        let (md_catalog, md_pkg_bytes, md_publisher) =
            crate::durable_state::app_state::fixture_save_document_installation(
                &store,
                "owner-1",
                "inst-multi-doc",
            );
        let md_verified = chariox_app_package::verify(
            &md_pkg_bytes,
            &chariox_app_package::VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![md_publisher],
            ),
        )
        .unwrap();
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &md_verified,
                &md_pkg_bytes,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 1024 * 1024,
                    reserved_bytes: 1024 * 1024,
                    host_reserve_bytes: 1024 * 1024,
                },
            )
            .unwrap();
        let (sup_stream, worker_stream) = tokio::io::duplex(64 * 1024);
        let md_gen = md_catalog.generation().to_string();
        let sup_channel = chariox_app_runtime::wire::Channel::new(
            sup_stream,
            md_gen.clone(),
            chariox_app_runtime::wire::Sender::Worker,
        )
        .unwrap();
        let mut worker_channel = chariox_app_runtime::wire::Channel::new(
            worker_stream,
            md_gen,
            chariox_app_runtime::wire::Sender::Supervisor,
        )
        .unwrap();
        struct NoopTestBroker;
        impl chariox_app_runtime::worker_peer::Broker for NoopTestBroker {
            fn handle(
                &self,
                _: chariox_app_runtime::worker_peer::BrokerRequest,
            ) -> chariox_app_runtime::worker_peer::BrokerFuture {
                Box::pin(async {
                    Err(chariox_app_runtime::wire::RemoteError {
                        code: "UNSUPPORTED".into(),
                        message: "unused in test".into(),
                        retryable: None,
                    })
                })
            }
        }
        let (md_peer, _md_events, md_peer_task) =
            chariox_app_runtime::worker_peer::WorkerPeer::start(
                sup_channel,
                Arc::new(NoopTestBroker),
                chariox_app_runtime::worker_peer::PeerLimits::default(),
            )
            .unwrap();
        let (md_activated, _md_worker_guard) =
            crate::runtime::app_worker::activate_in_memory_test_worker(
                "owner-1",
                md_catalog.clone(),
                md_peer,
                md_peer_task,
            );
        router
            .runtime_state_for_tests()
            .app_control()
            .publish_app_worker("owner-1", md_activated)
            .unwrap();

        let hold_doc_a_entered = Arc::new(tokio::sync::Notify::new());
        let hold_doc_a_release = Arc::new(tokio::sync::Notify::new());
        let hold_entered_w = hold_doc_a_entered.clone();
        let hold_release_w = hold_doc_a_release.clone();
        let md_worker_loop = tokio::spawn(async move {
            use chariox_app_runtime::wire::{Message, Outcome, Success, WIRE_VERSION};
            while let Ok(msg) = worker_channel.receive(Duration::from_secs(30)).await {
                if let Message::Request {
                    generation,
                    id,
                    params,
                    ..
                } = msg
                {
                    let doc_id = params
                        .get("input")
                        .and_then(|v| v.get("documentId").or_else(|| v.get("id")))
                        .or_else(|| params.get("documentId").or_else(|| params.get("id")))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let content = params
                        .get("input")
                        .and_then(|v| v.get("content"))
                        .or_else(|| params.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let result = if doc_id == "doc-B" {
                        json!({ "id": "save-8", "documentId": "copy-A-irrelevant", "savedRevision": "8" })
                    } else if doc_id == "doc-abandoned" {
                        json!({ "id": "save-9", "documentId": "doc-abandoned", "savedRevision": "9" })
                    } else if content == "direct-mcp-v2" {
                        hold_entered_w.notify_one();
                        hold_release_w.notified().await;
                        json!({ "id": "save-c2", "documentId": "doc-C", "savedRevision": "2" })
                    } else {
                        hold_entered_w.notify_one();
                        hold_release_w.notified().await;
                        json!({ "id": "save-4", "documentId": "copy-B", "savedRevision": "4" })
                    };
                    let _ = worker_channel
                        .send(
                            &Message::Response {
                                version: WIRE_VERSION,
                                generation,
                                id,
                                outcome: Outcome::Success(Success { result }),
                            },
                            Duration::from_secs(5),
                        )
                        .await;
                }
            }
        });

        let dispatch_user = |id: &str, req: LocalDaemonRequest| {
            let mut cmd = KernelCommand::from_local_request(id, None, None, &req);
            cmd.caller = cmd
                .caller
                .with_connection_class(KernelConnectionClass::Terminal);
            cmd.caller.user_id = Some("owner-1".into());
            (cmd, req)
        };
        let (cmd, req) = dispatch_user(
            "open-client-rendered-md-view",
            LocalDaemonRequest::OpenUserAppView(crate::local::OpenUserAppViewRequest {
                installation_id: "inst-multi-doc".into(),
                host: None,
            }),
        );
        let md_view_id = match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::UserAppViewOpened { view, .. } => view.view_id,
            other => panic!("unexpected OpenUserAppView response: {other:?}"),
        };

        let sha_doc_a3 = "5555555555555555555555555555555555555555555555555555555555555555";
        let md_origin = "https://app.multi-doc.invalid";
        // Controller-produced receipts and Saved resolutions use the shared `"document:<id>"`
        // contract (`browser-controller-app-cutover.mjs:413,448`).
        let md_r_a3 = json!({
            "saveReceiptId": "ctrl-save:roomA:docA:3",
            "savedRevision": "3",
            "sha256": sha_doc_a3,
            "semanticDigests": [sha_doc_a3],
            "installation": "inst-multi-doc",
            "origin": md_origin,
            "documentKey": "document:doc-A",
            "recordedAtMs": 1_700_000_030_000u64,
        });
        worker_a.save_receipts.lock().unwrap().push(md_r_a3.clone());
        worker_a.saved_resolutions.lock().unwrap().push(json!({
            "itemId": "tab:md-a",
            "installation": "inst-multi-doc",
            "origin": md_origin,
            "documentKey": "document:doc-A",
            "sha256": sha_doc_a3,
            "semanticDigests": [sha_doc_a3],
            "saveReceiptId": "ctrl-save:roomA:docA:3",
            "savedRevision": "3",
            "recordedAtMs": 1_700_000_030_000u64,
        }));
        let md_bseq_a3 = router
            .runtime_state_for_tests()
            .next_app_cutover_backend_commit_seq();
        router
            .runtime_state_for_tests()
            .record_app_cutover_backend_commit_watermark(
                room_a.id(),
                "inst-multi-doc",
                "t-md-a",
                "save_document",
                &json!({ "documentId": "doc-A" }),
                &json!({ "id": "save-3", "savedRevision": "3" }),
                md_bseq_a3,
            );
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt_with_commit_seq(
                room_a.id(),
                md_r_a3,
                Some(md_bseq_a3),
            );
        // Independent save to "doc-B" through the REAL client-rendered CallUserAppView entry point
        // whose response carries a different ID (`id: "save-8"`). MUST watermark `document:doc-B`
        // and MUST NOT invalidate Room A's `document:doc-A` rev 3!
        let (cmd, req) = dispatch_user(
            "call-user-view-save-doc-b",
            LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
                view_id: md_view_id.clone(),
                method: "save_document".into(),
                input: json!({ "documentId": "doc-B", "content": "v8" }),
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::UserAppViewCallResult {
                result: Some(val),
                error: None,
            } => {
                assert_eq!(val["id"], json!("save-8"));
                assert_eq!(val["savedRevision"], json!("8"));
            }
            other => panic!("unexpected doc-B CallUserAppView response: {other:?}"),
        }

        // Also prove that a healthy multi-host Begin exceeding the old 15s Room peer fallback
        // (both Room workers delaying 15.2s) succeeds through the real Room peer route AND fans
        // out concurrently (< 22s total instead of > 30.4s sequential)!
        worker_a.begin_delay_ms.store(15_200, Ordering::SeqCst);
        worker_b.begin_delay_ms.store(15_200, Ordering::SeqCst);
        let begin_started = Instant::now();
        let (cmd, req) = dispatch_host(
            "scope-begin-multidoc",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-multi-doc".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, .. } => {
                assert!(
                    ready,
                    "healthy >15s Room peer Begin MUST succeed and doc-B rev 8 MUST NOT invalidate doc-A rev 3"
                );
            }
            other => panic!("unexpected multidoc begin: {other:?}"),
        }
        let begin_elapsed = begin_started.elapsed();
        worker_a.begin_delay_ms.store(0, Ordering::SeqCst);
        worker_b.begin_delay_ms.store(0, Ordering::SeqCst);
        assert!(
            begin_elapsed >= Duration::from_secs(15),
            "test must genuinely exceed 15s Room peer hop (took {:?})",
            begin_elapsed
        );
        assert!(
            begin_elapsed < Duration::from_secs(22),
            "multi-host Begin MUST fan out concurrently across Room hosts (2x15.2s took {:?})",
            begin_elapsed
        );

        let (cmd, req) = dispatch_host(
            "scope-verify-multidoc",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-multi-doc".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let md_handoff = match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                assert!(
                    ready,
                    "Verify MUST pass for doc-A rev 3 despite doc-B rev 8"
                );
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected multidoc verify: {other:?}"),
        };

        // Now dispatch a REAL client-rendered `CallUserAppView` save using the operation-level
        // `id` target (`{ id: "doc-A", content: '{"documentId":"copy-B"}' }`) where BOTH the
        // nested JSON content (`copy-B`) AND the backend response (`{ id: "save-4", documentId: "copy-C" }`)
        // carry different document IDs while racing in-flight with CommitStop!
        let router_for_call = router.clone();
        let view_id_for_call = md_view_id.clone();
        let user_call_task = tokio::spawn(async move {
            let req = LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
                view_id: view_id_for_call,
                method: "save_document".into(),
                input: json!({ "id": "doc-A", "content": "{\"documentId\":\"copy-B\"}" }),
            });
            let mut cmd =
                KernelCommand::from_local_request("call-user-view-save-doc-a", None, None, &req);
            cmd.caller = cmd
                .caller
                .with_connection_class(KernelConnectionClass::Terminal);
            cmd.caller.user_id = Some("owner-1".into());
            router_for_call.dispatch(cmd, req).await
        });
        hold_doc_a_entered.notified().await;

        let rt_for_release = router.runtime_state_for_tests().clone();
        let hold_doc_a_release_first = hold_doc_a_release.clone();
        let release_task = tokio::spawn(async move {
            for _ in 0..100 {
                if rt_for_release.enter_app_view_cutover_call().is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(
                rt_for_release.enter_app_view_cutover_call().is_none(),
                "CommitStop MUST fence new CallUserAppView calls while draining in-flight doc-A save"
            );
            hold_doc_a_release_first.notify_one();
        });

        let (cmd, req) = dispatch_host(
            "scope-commit-stop-user-save-race",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::CommitStop,
                operation_id: Some("op-multi-doc".into()),
                handoff_token: Some(md_handoff.clone()),
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(
                    !ready,
                    "CommitStop MUST drain CallUserAppView doc-A rev 4 (response id save-4) and reject Room A rev 3"
                );
                assert_eq!(state["committed"], json!(false));
                let sup = blockers
                    .iter()
                    .find(|b| b["kind"] == json!("saved_resolution_superseded"))
                    .expect(
                        "expected saved_resolution_superseded blocker for CallUserAppView save",
                    );
                assert_eq!(sup["currentSavedRevision"], json!("4"));
            }
            other => panic!("unexpected user-domain race commit_stop response: {other:?}"),
        }
        release_task.await.unwrap();
        match user_call_task.await.unwrap().unwrap() {
            LocalDaemonResponse::UserAppViewCallResult {
                result: Some(val),
                error: None,
            } => {
                assert_eq!(val["id"], json!("save-4"));
                assert_eq!(val["savedRevision"], json!("4"));
            }
            other => panic!("unexpected in-flight doc-A CallUserAppView response: {other:?}"),
        }

        // 10b. Review 6164152494 Finding 1: Direct runtime MCP App tool save (`invoke_bound_app_tool`)
        //      racing a held CommitStop MUST acquire the shared cutover write fence, drain before
        //      CommitStop finalizes, record its commit watermark (superseding the browser receipt
        //      for rev "4" with rev "5"), reject shutdown with `saved_resolution_superseded`, AND
        //      fence any new direct MCP tool call with `APP_CUTOVER_COMMITTING_STOP`!
        let direct_agent = {
            let rt = router.runtime_state_for_tests();
            let spawned = rt
                .owned
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(room_a.id(), "dev-stub")
                        .with_owner_user_id("owner-1"),
                )
                .unwrap();
            rt.owned
                .agent_store
                .grant_extension(
                    spawned.id(),
                    crate::extension::ExtensionGrant::app("inst-multi-doc"),
                )
                .unwrap()
        };
        let direct_tool = {
            let rt = router.runtime_state_for_tests();
            let permit = rt.app_control().try_admit().unwrap();
            rt.app_control()
                .app_extension_tools_for_agent_admitted(
                    &direct_agent,
                    &std::collections::BTreeSet::new(),
                    &permit,
                )
                .unwrap()
                .into_iter()
                .find(|t| t.name == "inst-multi-doc")
                .expect("bound inst-multi-doc must expose save_document tool")
        };
        // Bind Room A's browser receipt & Saved resolution to a fresh document "doc-C" at rev "1",
        // then Verify so CommitStop holds a valid handoffToken before the direct MCP save races it.
        let md_r_c1 = json!({
            "saveReceiptId": "ctrl-save:roomA:docC:1",
            "savedRevision": "1",
            "sha256": sha_doc_a3,
            "semanticDigests": [sha_doc_a3],
            "installation": "inst-multi-doc",
            "origin": md_origin,
            "documentKey": "document:doc-C",
            "recordedAtMs": 1_700_000_040_000u64,
        });
        worker_a.save_receipts.lock().unwrap().clear();
        worker_a.save_receipts.lock().unwrap().push(md_r_c1.clone());
        worker_a.saved_resolutions.lock().unwrap().clear();
        worker_a.saved_resolutions.lock().unwrap().push(json!({
            "itemId": "tab:md-c",
            "installation": "inst-multi-doc",
            "origin": md_origin,
            "documentKey": "document:doc-C",
            "sha256": sha_doc_a3,
            "semanticDigests": [sha_doc_a3],
            "saveReceiptId": "ctrl-save:roomA:docC:1",
            "savedRevision": "1",
            "recordedAtMs": 1_700_000_040_000u64,
        }));
        let md_bseq_c1 = router
            .runtime_state_for_tests()
            .next_app_cutover_backend_commit_seq();
        router
            .runtime_state_for_tests()
            .record_app_cutover_save_receipt_with_commit_seq(
                room_a.id(),
                md_r_c1,
                Some(md_bseq_c1),
            );
        let (cmd, req) = dispatch_host(
            "scope-verify-direct-mcp-race",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Verify,
                operation_id: Some("op-multi-doc".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let direct_race_handoff = match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(
                    ready,
                    "Verify must succeed for doc-C rev 1 before direct MCP race: blockers={blockers:?} state={state:?}"
                );
                state["handoffToken"].as_str().unwrap().to_string()
            }
            other => panic!("unexpected verify before direct MCP race: {other:?}"),
        };
        let rt_for_direct = router.runtime_state_for_tests().clone();
        let agent_for_direct = direct_agent.clone();
        let tool_for_direct = direct_tool.clone();
        let direct_save_task = tokio::spawn(async move {
            rt_for_direct
                .invoke_bound_app_tool(
                    &agent_for_direct,
                    "run-direct-race-1",
                    &tool_for_direct,
                    json!({ "documentId": "doc-C", "content": "direct-mcp-v2" }),
                    None,
                )
                .await
        });
        hold_doc_a_entered.notified().await;

        let rt_for_direct_fence = router.runtime_state_for_tests().clone();
        let agent_for_fence = direct_agent.clone();
        let tool_for_fence = direct_tool.clone();
        let direct_release_task = tokio::spawn(async move {
            for _ in 0..100 {
                if rt_for_direct_fence.enter_app_view_cutover_call().is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(
                rt_for_direct_fence.enter_app_view_cutover_call().is_none(),
                "CommitStop MUST fence new direct MCP App tool calls while draining in-flight save"
            );
            let fenced_err = rt_for_direct_fence
                .invoke_bound_app_tool(
                    &agent_for_fence,
                    "run-direct-fenced-2",
                    &tool_for_fence,
                    json!({ "documentId": "doc-C", "content": "direct-mcp-blocked" }),
                    None,
                )
                .await
                .expect_err("new direct MCP App tool call MUST be rejected while CommitStop holds write fence");
            assert!(
                fenced_err.to_string().contains("APP_CUTOVER_COMMITTING_STOP"),
                "expected APP_CUTOVER_COMMITTING_STOP error for fenced direct MCP tool call, got: {fenced_err}"
            );
            hold_doc_a_release.notify_one();
        });

        let (cmd, req) = dispatch_host(
            "scope-commit-stop-direct-mcp-race",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::CommitStop,
                operation_id: Some("op-multi-doc".into()),
                handoff_token: Some(direct_race_handoff.clone()),
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(
                    !ready,
                    "CommitStop MUST drain in-flight direct MCP save rev 2 and reject rev 1 Saved resolution: state={state:?}"
                );
                assert_eq!(state["committed"], json!(false));
                let sup = blockers
                    .iter()
                    .find(|b| b["kind"] == json!("saved_resolution_superseded"))
                    .expect("expected saved_resolution_superseded blocker for direct MCP save");
                assert_eq!(sup["currentSavedRevision"], json!("2"));
            }
            other => panic!("unexpected direct-MCP-race commit_stop response: {other:?}"),
        }
        direct_release_task.await.unwrap();
        let direct_res = direct_save_task.await.unwrap().unwrap();
        assert!(direct_res.ok);
        assert_eq!(direct_res.payload["savedRevision"], json!("2"));
        assert!(
            router
                .runtime_state_for_tests()
                .enter_app_view_cutover_call()
                .is_some(),
            "rejected CommitStop after direct MCP save race MUST release the write fence"
        );
        let md_handoff = direct_race_handoff;

        // 11. Multi-batch (> 8 Rooms) resumable Begin, abandoned CommitStop lease expiry,
        //     and shortened-TTL Verify + handoff + CommitStop completing strictly past initial TTL!
        let (cmd, req) = dispatch_host(
            "scope-abort-before-9-rooms",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Abort,
                operation_id: Some("op-multi-doc".into()),
                handoff_token: Some(md_handoff),
                resolution: None,
            }),
        );
        let _ = router.dispatch(cmd, req).await.unwrap();
        worker_a.saved_resolutions.lock().unwrap().clear();
        worker_a.save_receipts.lock().unwrap().clear();
        worker_a.admission_closed.store(true, Ordering::SeqCst);
        worker_b.admission_closed.store(true, Ordering::SeqCst);
        worker_a.resolved.store(true, Ordering::SeqCst);
        worker_b.resolved.store(true, Ordering::SeqCst);

        // 11a. Review 6161954265 Finding 1: Abandoned CommitStop that returns `inProgress`
        //      MUST expire its task and release the shutdown write fence with the operation lease
        //      so a normal CallUserAppView save succeeds without issuing any other cutover command!
        worker_a.verify_delay_ms.store(220, Ordering::SeqCst);
        worker_b.verify_delay_ms.store(220, Ordering::SeqCst);
        router
            .runtime_state_for_tests()
            .set_lease_ttl_override_ms(Some(400));
        router
            .runtime_state_for_tests()
            .set_begin_sync_wait_override_ms(Some(100));
        router
            .runtime_state_for_tests()
            .set_lease_keepalive_override_ms(Some(120));
        let (cmd, req) = dispatch_host(
            "scope-begin-abandoned-commit",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-abandoned-commit".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let _ = router.dispatch(cmd, req).await.unwrap();
        let mut abandoned_handoff = None;
        for poll in 0..10 {
            let (cmd, req) = dispatch_host(
                &format!("scope-verify-abandoned-commit-{poll}"),
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Verify,
                    operation_id: Some("op-abandoned-commit".into()),
                    handoff_token: None,
                    resolution: None,
                }),
            );
            match router.dispatch(cmd, req).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier { ready, state, .. } => {
                    if state["inProgress"] == json!(true) {
                        continue;
                    }
                    assert!(ready, "abandoned-commit Verify must mint handoffToken");
                    abandoned_handoff = Some(state["handoffToken"].as_str().unwrap().to_string());
                    break;
                }
                other => panic!("unexpected abandoned-commit Verify response: {other:?}"),
            }
        }
        let abandoned_handoff = abandoned_handoff.expect("expected handoffToken before CommitStop");
        let (cmd, req) = dispatch_host(
            "scope-commit-stop-abandoned-once",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::CommitStop,
                operation_id: Some("op-abandoned-commit".into()),
                handoff_token: Some(abandoned_handoff),
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(!ready);
                assert_eq!(state["inProgress"], json!(true));
                assert_eq!(state["committed"], json!(false));
                assert_eq!(
                    blockers[0]["kind"],
                    json!("cutover_commit_stop_in_progress")
                );
            }
            other => panic!("unexpected abandoned CommitStop response: {other:?}"),
        }
        // While lease is live, normal CallUserAppView MUST be rejected with APP_CUTOVER_COMMITTING_STOP.
        let (cmd, req) = dispatch_user(
            "call-user-view-during-abandoned-commit",
            LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
                view_id: md_view_id.clone(),
                method: "save_document".into(),
                input: json!({ "documentId": "doc-abandoned", "content": "blocked" }),
            }),
        );
        match router.dispatch(cmd, req).await {
            Err(err) => {
                assert!(
                    err.to_string().contains("APP_CUTOVER_COMMITTING_STOP"),
                    "expected APP_CUTOVER_COMMITTING_STOP while abandoned CommitStop lease is active, got: {err}"
                );
            }
            Ok(LocalDaemonResponse::UserAppViewCallResult {
                error: Some(err), ..
            }) => {
                assert!(
                    err.code.contains("APP_CUTOVER_COMMITTING_STOP")
                        || err.message.contains("APP_CUTOVER_COMMITTING_STOP"),
                    "expected APP_CUTOVER_COMMITTING_STOP error, got: {err:?}"
                );
            }
            other => {
                panic!("CallUserAppView must be fenced while CommitStop lease is active: {other:?}")
            }
        }
        // Setup stops polling (NO further cutover command issued!): wait past the 400ms lease expiry.
        tokio::time::sleep(Duration::from_millis(550)).await;
        // Normal App entry point MUST succeed without issuing any cutover command!
        let (cmd, req) = dispatch_user(
            "call-user-view-after-abandoned-commit-expiry",
            LocalDaemonRequest::CallUserAppView(crate::local::CallUserAppViewRequest {
                view_id: md_view_id.clone(),
                method: "save_document".into(),
                input: json!({ "documentId": "doc-abandoned", "content": "saved-after-expiry" }),
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::UserAppViewCallResult {
                result: Some(val),
                error: None,
            } => {
                assert_eq!(val["savedRevision"], json!("9"));
            }
            other => panic!(
                "normal CallUserAppView save MUST succeed after abandoned CommitStop lease expiry without another cutover command: {other:?}"
            ),
        }
        assert!(
            !router.runtime_state_for_tests().is_app_tab_cutover_active(),
            "expired abandoned CommitStop must clear active cutover state"
        );
        md_worker_loop.abort();
        worker_a.verify_delay_ms.store(0, Ordering::SeqCst);
        worker_b.verify_delay_ms.store(0, Ordering::SeqCst);
        router
            .runtime_state_for_tests()
            .set_lease_ttl_override_ms(None);

        // 11b. Multi-batch (> 8 Rooms) Begin keepalive + shortened-TTL Verify & CommitStop
        //      completing strictly PAST the initial lease TTL via current acknowledged controller
        //      deadlines and handoff keepalives (Review 6161954265 Finding 2).
        let mut extra_workers = Vec::new();
        let mut extra_room_ids = Vec::new();
        for idx in 0..7usize {
            let w = spawn_room_worker(
                addr,
                &format!("cutover-room-worker-extra-{idx}"),
                &format!("cutover-room-machine-extra-{idx}"),
                shared_item_id,
                shared_sha,
                registry.clone(),
            )
            .await;
            w.resolved.store(true, Ordering::SeqCst);
            w.admission_closed.store(true, Ordering::SeqCst);
            w.begin_delay_ms.store(250, Ordering::SeqCst);
            w.lease_ttl_ms.store(1200, Ordering::SeqCst);
            let (extra_room, extra_slice) = {
                let mut app_guard = app_arc.lock().await;
                let extra_room = crate::app::KernelSessionService::new(&mut app_guard)
                    .create_session(CreateSessionRequest::new(
                        workspace.path().display().to_string(),
                        workspace.path().display().to_string(),
                    ))
                    .unwrap()
                    .0;
                let extra_slice = create_slice(
                    &mut app_guard,
                    &format!("room-extra-slice-{idx}"),
                    &w.daemon_id,
                    &w.machine_id,
                );
                (extra_room, extra_slice)
            };
            router
                .runtime_state_for_tests()
                .bind_room_environment_slice(
                    crate::local::BindRoomEnvironmentSliceRequest {
                        session_id: extra_room.id().into(),
                        slice_ref: extra_slice.id.clone(),
                    },
                    extra_room.owner_user_id(),
                )
                .unwrap();
            slices
                .set_status(
                    &extra_slice.id,
                    SliceStatus::Running,
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
            extra_room_ids.push(extra_room.id().to_string());
            extra_workers.push(w);
        }
        worker_a.begin_delay_ms.store(50, Ordering::SeqCst);
        worker_a.lease_ttl_ms.store(1200, Ordering::SeqCst);
        worker_a.verify_calls.store(0, Ordering::SeqCst);
        worker_b.begin_delay_ms.store(150, Ordering::SeqCst);
        worker_b.lease_ttl_ms.store(1200, Ordering::SeqCst);
        extra_workers[6]
            .begin_delay_ms
            .store(1600, Ordering::SeqCst);
        router
            .runtime_state_for_tests()
            .set_lease_ttl_override_ms(Some(1200));
        router
            .runtime_state_for_tests()
            .set_begin_sync_wait_override_ms(Some(200));
        router
            .runtime_state_for_tests()
            .set_lease_keepalive_override_ms(Some(250));

        let (cmd, req) = dispatch_host(
            "scope-begin-9-rooms",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-9-room-batches".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        match router.dispatch(cmd, req).await.unwrap() {
            LocalDaemonResponse::AppTabCutoverBarrier {
                ready,
                blockers,
                state,
            } => {
                assert!(
                    !ready,
                    "multi-batch Begin must return resumable inProgress state"
                );
                assert_eq!(state["inProgress"], json!(true));
                assert_eq!(state["totalHosts"], json!(10));
                assert_eq!(blockers[0]["kind"], json!("cutover_capture_in_progress"));
            }
            other => panic!("unexpected 9-room Begin response: {other:?}"),
        }

        // Poll Verify until Begin capture finishes, then run Verify across 9 sequential batches
        // (concurrency=1 across 9 Rooms x 150ms = ~1.6s+ > 1.2s shortened lease TTL!) so Verify
        // itself completes strictly past the initial 1.2s TTL using current acknowledged renewals!
        worker_a.verify_delay_ms.store(150, Ordering::SeqCst);
        worker_b.verify_delay_ms.store(150, Ordering::SeqCst);
        for w in &extra_workers {
            w.verify_delay_ms.store(150, Ordering::SeqCst);
        }
        router
            .runtime_state_for_tests()
            .set_max_room_concurrency_override(Some(1));

        let mut saw_capture_in_progress = false;
        let mut saw_verify_in_progress = false;
        let mut verify_phase_started: Option<Instant> = None;
        let mut verify_remaining_ms = 0u64;
        let mut batch_handoff = None;
        for poll in 0..40 {
            let (cmd, req) = dispatch_host(
                &format!("scope-verify-9-rooms-{poll}"),
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Verify,
                    operation_id: Some("op-9-room-batches".into()),
                    handoff_token: None,
                    resolution: None,
                }),
            );
            match router.dispatch(cmd, req).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    if state["inProgress"] == json!(true) {
                        assert!(!ready);
                        assert_eq!(state["totalHosts"], json!(10));
                        if blockers[0]["kind"] == json!("cutover_capture_in_progress") {
                            saw_capture_in_progress = true;
                        } else if blockers[0]["kind"] == json!("cutover_verify_in_progress") {
                            verify_phase_started.get_or_insert_with(Instant::now);
                            saw_verify_in_progress = true;
                        }
                        continue;
                    }
                    assert!(
                        ready,
                        "9-room Verify MUST succeed past the initial 1200ms TTL once all batches complete with live controller renewals: blockers={blockers:?} state={state:?}"
                    );
                    assert!(
                        state["hosts"].as_array().unwrap().len() >= 9,
                        "all 9 Room hosts must be verified"
                    );
                    verify_remaining_ms = state["leaseRemainingMs"].as_u64().unwrap_or(0);
                    assert!(
                        verify_remaining_ms > 0,
                        "Verify past initial TTL must report positive remaining acknowledged lease: state={state:?}"
                    );
                    batch_handoff = Some(state["handoffToken"].as_str().unwrap().to_string());
                    break;
                }
                other => panic!("unexpected 9-room Verify response: {other:?}"),
            }
        }
        assert!(
            saw_capture_in_progress,
            "multi-batch 9-room capture MUST exercise resumable capture inProgress poll"
        );
        assert!(
            saw_verify_in_progress,
            "multi-batch 9-room Verify MUST exercise resumable verify inProgress poll"
        );
        assert!(
            verify_phase_started
                .expect("Verify phase must start")
                .elapsed()
                >= Duration::from_millis(1050),
            "Verify phase must span multiple batches strictly past the 1200ms shortened lease TTL"
        );
        assert!(
            worker_a.verify_calls.load(Ordering::SeqCst) >= 2,
            "keepalive MUST renew early controller worker_a's 1200ms lease during Begin and Verify (verify_calls={})",
            worker_a.verify_calls.load(Ordering::SeqCst)
        );
        let batch_handoff = batch_handoff.expect("9-room Verify must mint handoffToken");

        // Wait inside the acknowledged handoff window so handoff_keepalive keeps verified
        // controllers current before CommitStop!
        let handoff_pause_ms = (verify_remaining_ms / 2).clamp(100, 350);
        tokio::time::sleep(Duration::from_millis(handoff_pause_ms)).await;

        // Review 6162853918 Finding 1 & Review 6163708047 Finding 1: If an early Room passes its
        // primary CommitStop check (`ready: true`), then navigates to a new document while later
        // CommitStop batches are still pending, AND its EDF renewal is STILL IN FLIGHT when the
        // last primary batch finishes (8 remaining Rooms x 60ms = ~480ms < renewal's 600ms delay),
        // CommitStop MUST drain the in-flight renewal, surface `tab_navigated`, reject shutdown,
        // and release the shutdown write fence!
        let (first_room_id, first_nav_flag, first_delay_atomic, first_verify_calls) = {
            let mut pairs: Vec<(String, Arc<AtomicBool>, Arc<AtomicU64>, Arc<AtomicUsize>)> = vec![
                (
                    room_a.id().to_string(),
                    worker_a.navigated.clone(),
                    worker_a.verify_delay_ms.clone(),
                    worker_a.verify_calls.clone(),
                ),
                (
                    room_b.id().to_string(),
                    worker_b.navigated.clone(),
                    worker_b.verify_delay_ms.clone(),
                    worker_b.verify_calls.clone(),
                ),
            ];
            for (rid, w) in extra_room_ids.iter().zip(extra_workers.iter()) {
                pairs.push((
                    rid.clone(),
                    w.navigated.clone(),
                    w.verify_delay_ms.clone(),
                    w.verify_calls.clone(),
                ));
            }
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            pairs.into_iter().next().unwrap()
        };
        worker_a.verify_delay_ms.store(60, Ordering::SeqCst);
        worker_b.verify_delay_ms.store(60, Ordering::SeqCst);
        for w in &extra_workers {
            w.verify_delay_ms.store(60, Ordering::SeqCst);
        }
        let calls_before_nav_race = first_verify_calls.load(Ordering::SeqCst);
        let nav_race_started = Instant::now();
        let mut triggered_nav = false;
        let mut saw_nav_block = false;
        for poll in 0..40 {
            let (cmd, req) = dispatch_host(
                &format!("scope-commit-stop-nav-race-{poll}"),
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::CommitStop,
                    operation_id: Some("op-9-room-batches".into()),
                    handoff_token: Some(batch_handoff.clone()),
                    resolution: None,
                }),
            );
            match router.dispatch(cmd, req).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    if state["inProgress"] == json!(true) {
                        let completed = state["completedHosts"].as_u64().unwrap_or(0);
                        if !triggered_nav && completed >= 2 {
                            // Batch 1 (first_room_id + kernel_browser_host) passed primary check!
                            // Delay first_room's EDF renewal (600ms) past the remaining 8 Rooms
                            // (~480ms) while staying inside its 1200ms lease TTL so the renewal
                            // is genuinely STILL IN FLIGHT when primary_fut finishes.
                            first_nav_flag.store(true, Ordering::SeqCst);
                            first_delay_atomic.store(600, Ordering::SeqCst);
                            triggered_nav = true;
                        }
                        continue;
                    }
                    assert!(
                        !ready,
                        "CommitStop MUST fail closed after draining an in-flight renewal on early room:{first_room_id} that discovers tab_navigated: state={state:?}"
                    );
                    assert_eq!(state["committed"], json!(false));
                    assert!(
                        blockers.iter().any(|b| {
                            b["kind"] == json!("tab_navigated")
                                && b["scope"] == json!(format!("room:{first_room_id}"))
                        }),
                        "CommitStop blockers must surface tab_navigated for room:{first_room_id}: blockers={blockers:?}"
                    );
                    assert!(
                        nav_race_started.elapsed() >= Duration::from_millis(800),
                        "CommitStop must wait for first_room's in-flight 600ms renewal instead of dropping it when primary batches finish at ~540ms (elapsed={:?})",
                        nav_race_started.elapsed()
                    );
                    assert!(
                        first_verify_calls.load(Ordering::SeqCst) >= calls_before_nav_race + 2,
                        "first_room must have executed both its primary CommitStop check and its in-flight EDF renewal"
                    );
                    saw_nav_block = true;
                    break;
                }
                other => panic!("unexpected nav-race CommitStop response: {other:?}"),
            }
        }
        assert!(
            triggered_nav && saw_nav_block,
            "must trigger navigation after early Room passed primary CommitStop check and reject shutdown"
        );
        assert!(
            router
                .runtime_state_for_tests()
                .enter_app_view_cutover_call()
                .is_some(),
            "rejected CommitStop MUST release the shutdown write fence"
        );
        first_nav_flag.store(false, Ordering::SeqCst);
        worker_a.verify_delay_ms.store(150, Ordering::SeqCst);
        worker_b.verify_delay_ms.store(150, Ordering::SeqCst);
        for w in &extra_workers {
            w.verify_delay_ms.store(150, Ordering::SeqCst);
        }

        // Now run CommitStop strictly past the shortened 1200ms TTL across all 9 batches!
        let commit_started = Instant::now();
        let mut saw_commit_stop_in_progress = false;
        let mut commit_stop_done = false;
        for poll in 0..40 {
            let (cmd, req) = dispatch_host(
                &format!("scope-commit-stop-9-rooms-{poll}"),
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::CommitStop,
                    operation_id: Some("op-9-room-batches".into()),
                    handoff_token: Some(batch_handoff.clone()),
                    resolution: None,
                }),
            );
            match router.dispatch(cmd, req).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    if state["inProgress"] == json!(true) {
                        saw_commit_stop_in_progress = true;
                        assert!(!ready);
                        assert_eq!(state["committed"], json!(false));
                        assert_eq!(
                            blockers[0]["kind"],
                            json!("cutover_commit_stop_in_progress")
                        );
                        assert!(
                            router
                                .runtime_state_for_tests()
                                .enter_app_view_cutover_call()
                                .is_none(),
                            "CommitStop shutdown write fence MUST stay held across resumable inProgress polls"
                        );
                        continue;
                    }
                    assert!(
                        ready,
                        "multi-batch CommitStop past initial 1200ms TTL MUST succeed cleanly once all batches finish: blockers={blockers:?} state={state:?}"
                    );
                    assert_eq!(state["committed"], json!(true));
                    commit_stop_done = true;
                    break;
                }
                other => panic!("unexpected 9-room CommitStop response: {other:?}"),
            }
        }
        assert!(
            saw_commit_stop_in_progress,
            "multi-batch 9-room CommitStop MUST exercise resumable commit_stop inProgress poll"
        );
        assert!(
            commit_started.elapsed() >= Duration::from_millis(1250),
            "CommitStop must complete strictly past the initial 1200ms TTL (elapsed={:?})",
            commit_started.elapsed()
        );
        assert!(
            commit_stop_done,
            "multi-batch CommitStop MUST finish committed=true"
        );
        router
            .runtime_state_for_tests()
            .set_begin_sync_wait_override_ms(None);
        router
            .runtime_state_for_tests()
            .set_lease_keepalive_override_ms(None);
        router
            .runtime_state_for_tests()
            .set_lease_ttl_override_ms(None);
        router
            .runtime_state_for_tests()
            .set_max_room_concurrency_override(None);
        for w in extra_workers {
            let _ = w.stop.send(());
            let _ = w.task.await;
        }

        let _ = worker_a.stop.send(());
        let _ = worker_b.stop.send(());
        let _ = worker_a.task.await;
        let _ = worker_b.task.await;
        let _ = stop_relay.send(());
        let _ = relay_task.await;
    }

    /// Review 6162853918 Finding 3: Prove Earliest-Deadline-First (EDF) renewal scheduling
    /// and fleet-sized renewal concurrency keep a 64-Room fleet alive under exact production
    /// primary concurrency (`MAX_ROOM_CUTOVER_CONCURRENCY = 8`) and exact production timing
    /// ratios (`40s Verify : 100s keepalive : 25s sync wait : 300s TTL`, scaled 1:50 ->
    /// `800ms Verify : 2000ms keepalive : 500ms sync wait : 6000ms TTL`), where 8 primary
    /// batches take > 6000ms and would starve an unprioritized fixed-8 renewal queue!
    #[tokio::test]
    async fn cutover_edf_renewal_keeps_64_room_fleet_alive_under_production_ratios() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use chariox_relay::protocol::{DaemonRegistration, RelayEnvelope};
        use chariox_relay::{RelayConfig, RelayServer};
        use futures_util::{SinkExt, StreamExt};
        use tokio::sync::oneshot;
        use tokio_tungstenite::{connect_async, tungstenite::Message};

        use crate::session::CreateSessionRequest;
        use crate::slice::{
            CreateSliceInput, SliceBackendKind, SliceDisplayBackend, SliceDisplayMode,
            SliceRelayEndpoint, SliceStatus,
        };
        use crate::transport::relay_crypto;
        use crate::transport::relay_peer::{
            RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
        };
        use crate::transport::room_browser_controller::{
            RoomBrowserControllerCommand, RoomBrowserControllerResult,
        };

        const FLEET_ROOMS: usize = 64;
        const LEASE_TTL_MS: u64 = 6000; // 300s scaled 1:50
        const KEEPALIVE_MS: u64 = 2000; // 100s (TTL / 3)
        const VERIFY_DELAY_MS: u64 = 800; // 40s (40/300 * TTL, within 50s peer budget)
        const SYNC_WAIT_MS: u64 = 500; // 25s (25/300 * TTL)

        let workspace = crate::test_support::TestWorktree::new("cutover-edf-64-rooms");
        let server = Arc::new(RelayServer::new(RelayConfig {
            host: "127.0.0.1".into(),
            port: 0,
            shared_token: Some("cutover-edf-token".into()),
        }));
        let listener = server.bind_listener().await.unwrap();
        let addr = listener.local_addr().unwrap();
        let registry = server.registry();
        let (stop_relay, stopped_relay) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = stopped_relay.await;
                })
                .await
                .unwrap();
        });

        let mut home_config = DaemonConfig::for_tests();
        home_config.daemon_id = "cutover-edf-home".into();
        home_config.relay_url = Some(format!("ws://{addr}"));
        home_config.relay_token = Some("cutover-edf-token".into());
        home_config.relay_request_timeout_ms = 5_000;
        let mut app = DaemonApp::bootstrap(home_config.clone()).unwrap();

        let verify_delay_shared = Arc::new(AtomicU64::new(0));
        let mut workers = Vec::with_capacity(FLEET_ROOMS);
        let mut room_slices = Vec::with_capacity(FLEET_ROOMS);

        for idx in 0..FLEET_ROOMS {
            let worker_config = DaemonConfig::for_tests();
            let private_key = worker_config.relay_private_key.clone();
            let public_key = worker_config.relay_public_key.clone();
            let did = format!("cutover-edf-worker-{idx:03}");
            let mid = format!("cutover-edf-machine-{idx:03}");
            let vdelay_c = verify_delay_shared.clone();
            let admission_c = Arc::new(AtomicBool::new(true));
            let lease_exp_c: Arc<std::sync::Mutex<Option<Instant>>> =
                Arc::new(std::sync::Mutex::new(None));
            let verify_calls_c = Arc::new(AtomicUsize::new(0));
            let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
            let did_t = did.clone();
            let mid_t = mid.clone();
            let verify_calls_w = verify_calls_c.clone();
            let task = tokio::spawn(async move {
                let relay_url = format!("ws://{addr}");
                let (mut socket, handshake) = connect_async(&relay_url).await.unwrap();
                let registration = DaemonRegistration {
                    auth_token: "cutover-edf-token".into(),
                    daemon_id: did_t.clone(),
                    machine_id: mid_t,
                    machine_alias: None,
                    os_name: Some("linux".into()),
                    kernel_started_at_ms: crate::session::unix_epoch_ms(),
                    daemon_alias: None,
                    kernel_alias: None,
                    public_key,
                    capabilities: vec!["kernel_websocket".into(), "relay_peer_transport".into()],
                    available_providers: vec!["managed-dev-stub".into()],
                    provider_accounts: Vec::new(),
                    accepting_remote_leases: true,
                    leased_agent_count: 0,
                    local_session_count: 0,
                    local_protocol: Some(
                        chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                    ),
                };
                socket
                    .send(Message::Text(
                        serde_json::to_string(
                            &crate::transport::relay_socket_connect::daemon_register(
                                &relay_url,
                                &handshake,
                                registration,
                                &private_key,
                            )
                            .unwrap(),
                        )
                        .unwrap()
                        .into(),
                    ))
                    .await
                    .unwrap();
                loop {
                    tokio::select! {
                        _ = &mut stop_rx => {
                            let _ = socket.close(None).await;
                            break;
                        }
                        msg = socket.next() => {
                            let Some(Ok(Message::Text(text))) = msg else { continue; };
                            let Ok(RelayEnvelope::DaemonIncomingPeerRequest {
                                relay_request_id,
                                encrypted_request,
                                ..
                            }) = serde_json::from_str::<RelayEnvelope>(&text) else {
                                continue;
                            };
                            let decrypted = relay_crypto::decrypt_payload_for_private_key(
                                &private_key,
                                &encrypted_request,
                            )
                            .unwrap();
                            let peer_req: RelayPeerRequest =
                                serde_json::from_slice(&decrypted.plaintext).unwrap();
                            let peer_resp = match peer_req {
                                RelayPeerRequest::Ping { value } => RelayPeerResponse::Pong {
                                    value,
                                    daemon_id: did_t.clone(),
                                    relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
                                },
                                RelayPeerRequest::RoomBrowserController {
                                    session_id,
                                    slice_id,
                                    command: RoomBrowserControllerCommand::AppView { request },
                                } => {
                                    let val = match request {
                                        BrowserAppViewRequest::CutoverBegin { .. } => {
                                            *lease_exp_c.lock().unwrap() = Some(
                                                Instant::now()
                                                    + Duration::from_millis(LEASE_TTL_MS),
                                            );
                                            admission_c.store(true, Ordering::SeqCst);
                                            json!({
                                                "ready": true,
                                                "admissionClosed": true,
                                                "leaseRemainingMs": LEASE_TTL_MS,
                                                "blockers": [],
                                            })
                                        }
                                        BrowserAppViewRequest::CutoverVerify { .. } => {
                                            verify_calls_w.fetch_add(1, Ordering::SeqCst);
                                            let d = vdelay_c.load(Ordering::SeqCst);
                                            if d > 0 {
                                                tokio::time::sleep(Duration::from_millis(d)).await;
                                            }
                                            let mut exp = lease_exp_c.lock().unwrap();
                                            let expired = exp.is_none_or(|dl| Instant::now() >= dl);
                                            if expired {
                                                admission_c.store(false, Ordering::SeqCst);
                                                json!({
                                                    "ready": false,
                                                    "admissionClosed": false,
                                                    "blockers": [{ "kind": "cutover_not_started", "message": "controller lease expired" }],
                                                })
                                            } else {
                                                *exp = Some(
                                                    Instant::now()
                                                        + Duration::from_millis(LEASE_TTL_MS),
                                                );
                                                json!({
                                                    "ready": true,
                                                    "admissionClosed": true,
                                                    "leaseRemainingMs": LEASE_TTL_MS,
                                                    "blockers": [],
                                                })
                                            }
                                        }
                                        BrowserAppViewRequest::CutoverAbort { .. } => {
                                            admission_c.store(false, Ordering::SeqCst);
                                            json!({ "aborted": true, "admissionClosed": false })
                                        }
                                        other => panic!("unexpected EDF fleet request: {other:?}"),
                                    };
                                    RelayPeerResponse::RoomBrowserController {
                                        session_id,
                                        slice_id,
                                        result: RoomBrowserControllerResult::AppView {
                                            result: Some(val),
                                        },
                                    }
                                }
                                other => panic!("unexpected EDF peer request: {other:?}"),
                            };
                            let encrypted_response = Some(
                                relay_crypto::encrypt_payload_for_peer(
                                    &private_key,
                                    &decrypted.sender_public_key,
                                    &serde_json::to_vec(&peer_resp).unwrap(),
                                )
                                .unwrap(),
                            );
                            let _ = socket
                                .send(Message::Text(
                                    serde_json::to_string(
                                        &RelayEnvelope::DaemonIncomingPeerResponse {
                                            relay_request_id,
                                            encrypted_response,
                                            error: None,
                                        },
                                    )
                                    .unwrap()
                                    .into(),
                                ))
                                .await;
                        }
                    }
                }
            });
            let room = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    workspace.path().display().to_string(),
                    workspace.path().display().to_string(),
                ))
                .unwrap()
                .0;
            let slice = app
                .slices()
                .create(
                    &home_config.daemon_id,
                    &home_config.host_machine_id,
                    CreateSliceInput {
                        source_slice_ref: None,
                        name: format!("edf-slice-{idx:03}"),
                        backend: SliceBackendKind::LocalDocker,
                        os: "linux".into(),
                        display_mode: SliceDisplayMode::Headed,
                        display_backend: SliceDisplayBackend::default(),
                        workspace_id: None,
                        worktree_id: None,
                        workspace_mount: None,
                        development: None,
                        worker_kernel_ref: Some(did.clone()),
                        display_url: None,
                        provider_auth: Vec::new(),
                        from_saved_state: None,
                        now_ms: crate::session::unix_epoch_ms(),
                    },
                )
                .unwrap();
            app.slices()
                .set_relay_endpoint(
                    &slice.id,
                    Some(SliceRelayEndpoint {
                        url: format!("ws://{addr}"),
                        private: false,
                    }),
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
            app.slices()
                .set_worker_presence(
                    &slice.id,
                    Some(did.clone()),
                    Some(mid),
                    Vec::new(),
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
            room_slices.push((
                room.id().to_string(),
                room.owner_user_id().to_string(),
                slice.id,
            ));
            workers.push((did, verify_calls_c, stop_tx, task));
        }

        // Wait for all 64 workers to register with the relay.
        for (did, _, _, _) in &workers {
            for _ in 0..80 {
                if registry.read().await.daemon(did).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                registry.read().await.daemon(did).is_some(),
                "worker {did} failed to register with relay"
            );
        }

        let slices = app.slices().clone();
        let app_arc = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app_arc, 2);
        let rt = router.runtime_state_for_tests();
        for (room_id, owner_id, slice_id) in room_slices {
            rt.bind_room_environment_slice(
                crate::local::BindRoomEnvironmentSliceRequest {
                    session_id: room_id,
                    slice_ref: slice_id.clone(),
                },
                &owner_id,
            )
            .unwrap();
            slices
                .set_status(
                    &slice_id,
                    SliceStatus::Running,
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
        }
        // Production primary concurrency = 8 (NO override!), exact 40s:100s:25s:300s ratios.
        rt.set_lease_ttl_override_ms(Some(LEASE_TTL_MS));
        rt.set_lease_keepalive_override_ms(Some(KEEPALIVE_MS));
        rt.set_begin_sync_wait_override_ms(Some(SYNC_WAIT_MS));

        let dispatch_host = |id: &str, req: LocalDaemonRequest| {
            let mut cmd = KernelCommand::from_local_request(id, None, None, &req);
            cmd.caller = cmd
                .caller
                .with_connection_class(KernelConnectionClass::Host);
            (cmd, req)
        };

        // 1. All 64 Rooms finish Begin quickly (verify_delay = 0), matching the exact scenario
        //    where all controllers start Verify near their original TTL.
        let (cmd, req) = dispatch_host(
            "edf-begin-64",
            LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                action: AppTabCutoverBarrierAction::Begin,
                operation_id: Some("op-edf-64-rooms".into()),
                handoff_token: None,
                resolution: None,
            }),
        );
        let mut begin_done = matches!(
            router.dispatch(cmd, req).await.unwrap(),
            LocalDaemonResponse::AppTabCutoverBarrier { state, .. }
                if state["inProgress"] != json!(true)
        );
        // Set 40s-equivalent (200ms) Verify delay BEFORE polling Verify!
        verify_delay_shared.store(VERIFY_DELAY_MS, Ordering::SeqCst);

        let verify_started = Instant::now();
        let mut saw_verify_in_progress = false;
        let mut verified_ready = false;
        for poll in 0..80 {
            let (cmd, req) = dispatch_host(
                &format!("edf-verify-64-{poll}"),
                LocalDaemonRequest::AppTabCutoverBarrier(AppTabCutoverBarrierRequest {
                    action: AppTabCutoverBarrierAction::Verify,
                    operation_id: Some("op-edf-64-rooms".into()),
                    handoff_token: None,
                    resolution: None,
                }),
            );
            match router.dispatch(cmd, req).await.unwrap() {
                LocalDaemonResponse::AppTabCutoverBarrier {
                    ready,
                    blockers,
                    state,
                } => {
                    if state["inProgress"] == json!(true) {
                        if state["phase"] == json!("verify") {
                            begin_done = true;
                            saw_verify_in_progress = true;
                        }
                        continue;
                    }
                    assert!(
                        ready,
                        "64-Room fleet Verify MUST keep every Room alive under production concurrency=8 and 40s:300s timing ratio: blockers={blockers:?} state={state:?}"
                    );
                    assert!(
                        state["hosts"].as_array().unwrap().len() >= FLEET_ROOMS,
                        "all 64 Room hosts must be verified"
                    );
                    assert!(
                        state["leaseRemainingMs"].as_u64().unwrap_or(0) > 0,
                        "completed 64-Room Verify must report positive remaining lease"
                    );
                    verified_ready = true;
                    break;
                }
                other => panic!("unexpected 64-room Verify response: {other:?}"),
            }
        }
        assert!(
            begin_done && saw_verify_in_progress && verified_ready,
            "64-Room Verify loop must observe verify inProgress and finish ready (begin_done={begin_done}, saw_verify_in_progress={saw_verify_in_progress}, verified_ready={verified_ready}, elapsed={:?})",
            verify_started.elapsed()
        );
        assert!(
            verify_started.elapsed() >= Duration::from_millis(LEASE_TTL_MS),
            "64-Room Verify under production concurrency=8 must run past the initial {LEASE_TTL_MS}ms TTL (elapsed={:?})",
            verify_started.elapsed()
        );
        // Prove every Room was reached at least once (and late-batch Rooms received EDF renewal).
        assert!(
            workers
                .iter()
                .all(|(_, calls, _, _)| calls.load(Ordering::SeqCst) >= 1),
            "every Room in the 64-Room fleet must be verified"
        );
        assert!(
            workers
                .iter()
                .any(|(_, calls, _, _)| calls.load(Ordering::SeqCst) >= 2),
            "EDF renewal scheduler must actively renew Rooms before their deadline"
        );

        rt.set_lease_ttl_override_ms(None);
        rt.set_lease_keepalive_override_ms(None);
        rt.set_begin_sync_wait_override_ms(None);
        for (_, _, stop_tx, task) in workers {
            let _ = stop_tx.send(());
            let _ = task.await;
        }
        let _ = stop_relay.send(());
        let _ = relay_task.await;
    }
}
