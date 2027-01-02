// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Relay socket connection lifecycle and heartbeat loop.

use std::future::Future;

use super::*;
use crate::runtime::cloud_relay_control::cloud_relay_token_unusable;

mod binary_request;
mod managed_slice_activation;
mod network_path;
mod registration;
mod socket_thread;
mod web_older;
mod writer;
#[cfg(test)]
use managed_slice_activation::{
    managed_slice_token_confirmation_matches,
    spawn_pending_managed_slice_activation_confirmation_after_connect,
};
use managed_slice_activation::{socket_has_current_token, ManagedSliceActivationConfirmation};
#[cfg(test)]
pub(crate) use network_path::NetworkPath;
use network_path::{NetworkPathWatch, PathFollower};

#[cfg(test)]
pub async fn run_daemon_relay_connector(
    app: Arc<Mutex<DaemonApp>>,
    state: Arc<RwLock<RelayClientState>>,
    shutdown: watch::Receiver<bool>,
) {
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    run_daemon_relay_connector_with_router(router, state, shutdown).await;
}

pub async fn run_daemon_relay_connector_with_router(
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let presence = CloudPresencePublisher::start(Arc::clone(&router));
    run_daemon_relay_connector_inner(
        router,
        state,
        &mut shutdown,
        None,
        Some(&presence),
        NetworkPathWatch::spawn(),
    )
    .await;
    presence.finish().await;
}

/// The Cloud-relay connector with a network path the test feeds (row 1086).
#[cfg(test)]
pub async fn run_daemon_relay_connector_with_network(
    app: Arc<Mutex<DaemonApp>>,
    state: Arc<RwLock<RelayClientState>>,
    mut shutdown: watch::Receiver<bool>,
    network: watch::Receiver<NetworkPath>,
) {
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    let presence = CloudPresencePublisher::start(Arc::clone(&router));
    run_daemon_relay_connector_inner(
        router,
        state,
        &mut shutdown,
        None,
        Some(&presence),
        NetworkPathWatch::from_receiver(network),
    )
    .await;
    presence.finish().await;
}

#[cfg(test)]
pub async fn run_daemon_relay_connector_with_router_and_static_relay(
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    mut shutdown: watch::Receiver<bool>,
    relay_url: String,
    relay_token: String,
) {
    run_daemon_relay_connector_inner(
        router,
        state,
        &mut shutdown,
        Some(StaticRelayConfig {
            relay_url,
            relay_token,
        }),
        None,
        NetworkPathWatch::spawn(),
    )
    .await;
}

pub async fn run_daemon_relay_connector_with_static_relay(
    app: Arc<Mutex<DaemonApp>>,
    state: Arc<RwLock<RelayClientState>>,
    mut shutdown: watch::Receiver<bool>,
    relay_url: String,
    relay_token: String,
) {
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    run_daemon_relay_connector_inner(
        router,
        state,
        &mut shutdown,
        Some(StaticRelayConfig {
            relay_url,
            relay_token,
        }),
        None,
        NetworkPathWatch::spawn(),
    )
    .await;
}

/// The static-relay connector with a network path the test feeds (row 1086).
#[cfg(test)]
pub async fn run_daemon_relay_connector_with_static_relay_and_network(
    app: Arc<Mutex<DaemonApp>>,
    state: Arc<RwLock<RelayClientState>>,
    mut shutdown: watch::Receiver<bool>,
    relay_url: String,
    relay_token: String,
    network: watch::Receiver<NetworkPath>,
) {
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    run_daemon_relay_connector_inner(
        router,
        state,
        &mut shutdown,
        Some(StaticRelayConfig {
            relay_url,
            relay_token,
        }),
        None,
        NetworkPathWatch::from_receiver(network),
    )
    .await;
}

struct StaticRelayConfig {
    relay_url: String,
    relay_token: String,
}

const CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT: Duration = Duration::from_secs(15);
const _: () = assert!(
    crate::runtime::cloud_api_client::CLOUD_RELAY_TOKEN_REQUEST_TIMEOUT.as_millis()
        < CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT.as_millis()
);
const CLOUD_RELAY_PRESENCE_JITTER_SPREAD_MS: u64 = 5_000;
const RELAY_RECEIPT_STALL_LIMIT: Duration = Duration::from_secs(30);
// The relay pings every 15 seconds; 55 s tolerates two consecutive lost/delayed pings on lossy LTE.
const RELAY_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(55);
const RELAY_RECONNECT_BASE_DELAY_MS: u64 = 500;
const RELAY_RECONNECT_MAX_DELAY_MS: u64 = 15_000;
const RELAY_RECONNECT_JITTER_SPREAD_MS: u64 = 1_000;
const CLOUD_TOKEN_REFRESH_RETRY_BASE_DELAY_MS: u64 = 1_000;
const CLOUD_TOKEN_REFRESH_RETRY_MAX_DELAY_MS: u64 = 60_000;
/// A relay link that stayed up this long was healthy; a shorter one keeps the reconnect backoff growing.
const STABLE_RELAY_CONNECTION: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissingRelayConfigDisposition {
    LocalIdle,
    CloudUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CloudRelayRefreshResult {
    Refreshed,
    Failed(String),
    TimedOut,
}

fn should_refresh_cloud_relay(config: &crate::config::DaemonConfig) -> bool {
    crate::runtime::cloud_relay_control::cloud_relay_transport_selected(config)
}

/// The grant to renew although it has not run out: one the relay refused or, once per start, one
/// saved before Cloud sent its direct screen key. A machine that updated with such a grant would
/// otherwise refuse direct screens until the grant runs out.
fn grant_to_replace<'a>(
    refused: Option<&'a RefusedCredentials>,
    config: &'a crate::config::DaemonConfig,
    fetch_lease_key: &mut bool,
) -> Option<&'a str> {
    if let Some(refused) = refused {
        return Some(&refused.token);
    }
    let saved = config.relay_token.as_deref()?;
    (std::mem::take(fetch_lease_key) && local_browser::direct_renew::awaits_issuer_key(config))
        .then_some(saved)
}

/// How soon a kernel whose Cloud profile gave no relay asks again.
const CLOUD_RELAY_CONFIG_RETRY: Duration = Duration::from_secs(1);
/// A kernel without a relay still ages the machines it remembers: minutes until one is offline.
const IDLE_PASS_INTERVAL: Duration = Duration::from_secs(60);

fn missing_relay_config_disposition(
    config: &crate::config::DaemonConfig,
) -> MissingRelayConfigDisposition {
    if crate::runtime::cloud_relay_control::cloud_relay_transport_selected(config) {
        MissingRelayConfigDisposition::CloudUnavailable
    } else {
        MissingRelayConfigDisposition::LocalIdle
    }
}

fn should_start_cloud_token_refresh(task: Option<&JoinHandle<()>>) -> bool {
    task.is_none_or(|task| task.is_finished())
}

fn should_start_leased_projection_pump(task: Option<&JoinHandle<()>>) -> bool {
    task.is_none_or(|task| task.is_finished())
}

fn should_refresh_remote_inventory(dynamic_relay: bool, managed_slice_worker: bool) -> bool {
    dynamic_relay && !managed_slice_worker
}

/// Whether this connector owns the kernel's remote inventory. A slice-private connector shares the
/// primary's projection and must not replace it.
fn owns_remote_inventory(router: &CommandRouter, static_relay: &Option<StaticRelayConfig>) -> bool {
    should_refresh_remote_inventory(
        static_relay.is_none(),
        router.managed_slice_relay_identity().is_some(),
    )
}

fn cloud_presence_refresh_interval(daemon_id: &str) -> Duration {
    CLOUD_RELAY_PRESENCE_REFRESH_INTERVAL
        + Duration::from_millis(stable_jitter_ms(
            daemon_id,
            CLOUD_RELAY_PRESENCE_JITTER_SPREAD_MS,
        ))
}

#[derive(Debug)]
struct CloudPresencePublishSchedule {
    next_publish_at: Instant,
    interval: Duration,
}

impl CloudPresencePublishSchedule {
    fn new(now: Instant, daemon_id: &str) -> Self {
        Self {
            next_publish_at: now + cloud_presence_refresh_interval(daemon_id),
            interval: cloud_presence_refresh_interval(daemon_id),
        }
    }

    #[cfg(test)]
    fn new_with_interval(now: Instant, interval: Duration) -> Self {
        Self {
            next_publish_at: now + interval,
            interval,
        }
    }

    fn claim_publish_if_due(&mut self, now: Instant) -> bool {
        if now < self.next_publish_at {
            return false;
        }
        self.next_publish_at = now + self.interval;
        true
    }
}

fn stable_jitter_ms(value: &str, spread_ms: u64) -> u64 {
    if spread_ms == 0 {
        return 0;
    }
    value
        .as_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
        % spread_ms
}

fn relay_reconnect_delay(daemon_id: &str, attempt: u32) -> Duration {
    let capped_attempt = attempt.min(5);
    let backoff_ms = RELAY_RECONNECT_BASE_DELAY_MS.saturating_mul(1_u64 << capped_attempt);
    let bounded_backoff_ms = backoff_ms.min(RELAY_RECONNECT_MAX_DELAY_MS);
    let jitter_key = format!("{daemon_id}:{attempt}");
    Duration::from_millis(
        bounded_backoff_ms + stable_jitter_ms(&jitter_key, RELAY_RECONNECT_JITTER_SPREAD_MS),
    )
}

/// Pause before the next token refresh after one failed; each refresh already
/// spends its own timeout, so this grows past the socket reconnect delay.
fn cloud_token_refresh_retry_delay(daemon_id: &str, failures: u32) -> Duration {
    let backoff_ms = CLOUD_TOKEN_REFRESH_RETRY_BASE_DELAY_MS
        .saturating_mul(1_u64 << failures.min(6))
        .min(CLOUD_TOKEN_REFRESH_RETRY_MAX_DELAY_MS);
    Duration::from_millis(
        backoff_ms + stable_jitter_ms(daemon_id, RELAY_RECONNECT_JITTER_SPREAD_MS),
    )
}

/// The wait before asking again for a token: the backoff, and never less than
/// what Cloud said ("retry in 20 seconds").
fn token_renewal_retry_delay(
    daemon_id: &str,
    failures: u32,
    refresh_error: Option<&str>,
) -> Duration {
    let hint = refresh_error
        .and_then(cloud_retry_hint)
        .unwrap_or(Duration::ZERO);
    cloud_token_refresh_retry_delay(daemon_id, failures).max(hint)
}

pub(crate) use chariox_kernel_base::boundary_helpers::cloud_retry_hint;

pub(crate) use chariox_kernel_base::boundary_helpers::relay_refused_token;

/// The token and the relay that refused it. The refusal ends when either the
/// token or the relay changes: a private relay corrected to another URL must
/// be tried with the same token.
struct RefusedCredentials {
    relay_url: String,
    token: String,
}

impl RefusedCredentials {
    fn new(relay_url: &str, token: &str) -> Self {
        Self {
            relay_url: relay_url.into(),
            token: token.into(),
        }
    }

    fn matches(&self, relay_url: &str, token: &str) -> bool {
        self.relay_url == relay_url && self.token == token
    }
}

/// The relay's refusal that the socket reader already received when the
/// connection ended on another branch. Never waits: a reader still reading
/// has nothing to report.
fn reader_end_refused_token(reader_end: &mut oneshot::Receiver<socket_thread::ReaderEnd>) -> bool {
    match reader_end.try_recv() {
        Ok(socket_thread::ReaderEnd::RelayClose(reason)) => relay_refused_token(&reason),
        Ok(socket_thread::ReaderEnd::SocketClose(Some(frame))) => {
            relay_refused_token(&frame.reason)
        }
        _ => false,
    }
}

/// The safety net for a stopping kernel's last Close; a working writer writes it in milliseconds.
const RELAY_LAST_CLOSE_WAIT: Duration = Duration::from_secs(2);

/// A stopping kernel's Close tells the relay why it left: a hot reload (its browsers retry
/// within the swap) or a stop (they back off as for an outage). The relay goes by the last
/// message of the connection, so the Close goes behind what is already queued, nothing is queued
/// after it, and the writer ends once it has written it. This waits for that, and only gives up
/// on a writer stuck for [`RELAY_LAST_CLOSE_WAIT`].
async fn write_last_close(
    outgoing_tx: &RelayOutgoingSender,
    writer_done: &mut oneshot::Receiver<()>,
    kernel_reload: bool,
) {
    let close = RelayEnvelope::Close {
        reason: "daemon shutting down".to_string(),
        kernel_reload,
    };
    if !outgoing_tx.queue_last_close(close) {
        return;
    }
    if timeout(RELAY_LAST_CLOSE_WAIT, writer_done).await.is_err() {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "relay writer did not write the closing message in time; stopping it",
            serde_json::json!({ "wait_ms": RELAY_LAST_CLOSE_WAIT.as_millis() }),
        );
    }
}

/// Why the connection ended when the writer finished. The reader hands over the relay's
/// closing frame before its exit closes the writer, so both can be ready together and the
/// writer's end may be chosen first. A queue-full close the reader already holds still names
/// the reason (and is recorded for the user's explanation); a refusal is returned so the
/// connection still counts it. Never waits: a reader still reading has nothing to report.
async fn writer_end_reason(
    state: &Arc<RwLock<RelayClientState>>,
    relay_url: &str,
    reader_end: &mut oneshot::Receiver<socket_thread::ReaderEnd>,
) -> (&'static str, bool) {
    match reader_end.try_recv() {
        Ok(socket_thread::ReaderEnd::SocketClose(frame)) => {
            let refused = frame
                .as_ref()
                .is_some_and(|frame| relay_refused_token(&frame.reason));
            if frame.as_ref().is_some_and(reply_queue_full_close) {
                state.write().await.record_reply_queue_closed(relay_url);
                ("relay reply queue was full", refused)
            } else {
                ("relay close frame received", refused)
            }
        }
        Ok(socket_thread::ReaderEnd::RelayClose(reason)) => {
            ("relay writer ended", relay_refused_token(&reason))
        }
        _ => ("relay writer ended", false),
    }
}

/// The relay closed the socket because this kernel's reply queue was full.
fn reply_queue_full_close(frame: &tokio_tungstenite::tungstenite::protocol::CloseFrame) -> bool {
    frame.code == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Again
        && frame.reason == chariox_relay::protocol::REPLY_QUEUE_FULL_CLOSE_REASON
}

/// Drops of links that had just come up. Only a link that stayed up for
/// `STABLE_RELAY_CONNECTION` starts the backoff over.
#[derive(Default)]
struct DropBackoff {
    drops: u32,
}

impl DropBackoff {
    fn after_connection(&mut self, connected_for: Duration) {
        self.drops = if connected_for >= STABLE_RELAY_CONNECTION {
            0
        } else {
            self.drops.saturating_add(1)
        };
    }

    fn delay(&self, daemon_id: &str) -> Duration {
        if self.drops == 0 {
            return Duration::ZERO;
        }
        cloud_token_refresh_retry_delay(daemon_id, self.drops - 1)
    }
}

/// Relay settings that determine where and how the connector connects.
/// Unrelated daemon config updates do not change this key and never end a backoff wait.
#[derive(Clone, PartialEq)]
struct RelaySettingsKey {
    relay_url: Option<String>,
    relay_token: Option<String>,
    cloud_relay: Option<crate::config::PersistedCloudRelayProfile>,
}

impl RelaySettingsKey {
    fn from_config(config: &crate::config::DaemonConfig) -> Self {
        Self {
            relay_url: config.relay_url.clone(),
            relay_token: config.relay_token.clone(),
            cloud_relay: config.cloud_relay.clone(),
        }
    }
}

/// The connector's view of dynamic relay settings: waits end early when relay settings actually
/// change, and the change is kept for the next pass to reset its backoffs (row 2138).
struct RelaySettingsFollower {
    receiver: Option<watch::Receiver<RelaySettingsKey>>,
    last: Option<RelaySettingsKey>,
    changed: bool,
}

impl RelaySettingsFollower {
    fn static_relay() -> Self {
        Self {
            receiver: None,
            last: None,
            changed: false,
        }
    }

    fn observe(router: &CommandRouter) -> Self {
        let initial = RelaySettingsKey::from_config(&router.relay_config_snapshot());
        let (sender, receiver) = watch::channel(initial.clone());
        router.observe_relay_config_updates(move |config| {
            let next = RelaySettingsKey::from_config(config);
            sender.send_if_modified(|current| {
                if *current != next {
                    *current = next;
                    true
                } else {
                    false
                }
            });
        });
        Self {
            receiver: Some(receiver),
            last: Some(initial),
            changed: false,
        }
    }

    #[cfg(test)]
    fn from_receiver(receiver: watch::Receiver<RelaySettingsKey>) -> Self {
        let last = receiver.borrow().clone();
        Self {
            receiver: Some(receiver),
            last: Some(last),
            changed: false,
        }
    }

    fn note_seen(&mut self, config: &crate::config::DaemonConfig) {
        if self.receiver.is_some() {
            self.last = Some(RelaySettingsKey::from_config(config));
        }
    }

    fn has_watcher(&self) -> bool {
        self.receiver.is_some()
    }

    async fn next_change(&mut self) -> bool {
        let Some(receiver) = self.receiver.as_mut() else {
            return std::future::pending().await;
        };
        loop {
            {
                let current = receiver.borrow_and_update();
                if self.last.as_ref() != Some(&*current) {
                    self.last = Some(current.clone());
                    self.changed = true;
                    return true;
                }
            }
            if receiver.changed().await.is_err() {
                self.receiver = None;
                return false;
            }
        }
    }

    fn take_change(&mut self) -> bool {
        if let Some(receiver) = self.receiver.as_mut() {
            let current = receiver.borrow_and_update();
            if self.last.as_ref() != Some(&*current) {
                self.last = Some(current.clone());
                self.changed = true;
            }
        }
        std::mem::take(&mut self.changed)
    }
}

/// Waits `delay` before the next attempt. True when shutdown was asked. A change of the network path
/// (row 1086) or of the relay settings (row 2138) ends the wait at once: the next pass starts its
/// backoffs over.
async fn wait_for_reconnect_delay(
    shutdown: &mut watch::Receiver<bool>,
    path: &mut PathFollower,
    settings: &mut RelaySettingsFollower,
    delay: Duration,
) -> bool {
    if *shutdown.borrow() {
        return true;
    }
    let wait = path.wait(shutdown, delay);
    tokio::pin!(wait);
    loop {
        let watch_settings = settings.has_watcher();
        tokio::select! {
            stopped = &mut wait => return stopped,
            changed = settings.next_change(), if watch_settings => {
                if changed {
                    return false;
                }
            }
        }
    }
}

/// A relay socket that no longer leaves from the machine's current path is replaced at once.
const NETWORK_PATH_CHANGED: &str = "network path changed";

fn record_relay_reconnect(router: &CommandRouter, relay_url: &str, reason: &str, delay: Duration) {
    router
        .transport_health_store()
        .record_relay_reconnect_attempt(relay_url, reason, delay);
}

/// Whether a refreshed registration differs from the one the relay and Cloud already have. The
/// token is the socket's own and changes only through reauthentication, so it does not count.
fn registration_changed(
    sent: &chariox_relay::protocol::DaemonRegistration,
    refreshed: &chariox_relay::protocol::DaemonRegistration,
) -> bool {
    let mut refreshed = refreshed.clone();
    refreshed.auth_token.clone_from(&sent.auth_token);
    refreshed != *sent
}

async fn dynamic_relay_heartbeat_registration<F, Fut>(
    active_relay_url: &str,
    active_relay_token: &mut String,
    config: &crate::config::DaemonConfig,
    registration: F,
) -> Result<Option<chariox_relay::protocol::DaemonRegistration>, &'static str>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = chariox_relay::protocol::DaemonRegistration>,
{
    match relay_config_continuity(active_relay_url, active_relay_token, config) {
        RelayConfigContinuity::Continue => Ok(None),
        RelayConfigContinuity::Reconnect(reason) => Err(reason),
        RelayConfigContinuity::Reauthenticate => {
            let mut registration = registration().await;
            // MP-08/MP-10/MP-11: registration may read a newer config while
            // awaiting runtime metadata. Authenticate the credential belonging
            // to this continuity snapshot, then pick up further renewal on the
            // next heartbeat. Never close a live socket for that harmless race.
            registration.auth_token = config.relay_token.clone().ok_or("relay token missing")?;
            *active_relay_token = registration.auth_token.clone();
            Ok(Some(registration))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn reauthenticate_dynamic_relay_and_resume_slice_activation(
    router: &Arc<CommandRouter>,
    state: &Arc<RwLock<RelayClientState>>,
    peer_direct: &peer_direct::PeerDirectManager,
    slice_activation_signal: &connection_state::ManagedSliceActivationSignal,
    daemon_id: &str,
    relay_url: &str,
    active_relay_token: &mut String,
    registration_template: &chariox_relay::protocol::DaemonRegistration,
    outgoing_tx: &RelayOutgoingSender,
    reconnect_gate: &RelayReconnectGate,
    presence: Option<&CloudPresencePublisher>,
    slice_activation: &mut ManagedSliceActivationConfirmation,
    phase: &'static str,
) {
    let config = router.relay_config_snapshot();
    let continuity =
        dynamic_relay_heartbeat_registration(relay_url, active_relay_token, &config, || {
            std::future::ready(registration_template.clone())
        })
        .await;
    let reconnect_reason = match continuity {
        Ok(None) => None,
        Ok(Some(registration)) => {
            let reauthentication = RelayEnvelope::DaemonHeartbeat {
                daemon_id: daemon_id.to_string(),
                registration: Some(registration),
            };
            if send_outgoing_envelope(outgoing_tx, reauthentication).is_err() {
                Some("relay reauthentication send failed")
            } else {
                crate::logging::info_with_fields(
                    "daemon.relay_client",
                    "relay socket reauthentication queued",
                    serde_json::json!({
                        "relay_url": relay_url,
                        "phase": phase,
                    }),
                );
                if let Some(presence) = presence {
                    presence.publish(true, "relay reauthenticated");
                }
                peer_direct.notify_relay_identity_refreshed();
                None
            }
        }
        Err(reason) => Some(reason),
    };
    if let Some(reason) = reconnect_reason {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "relay socket reconnect requested",
            serde_json::json!({
                "relay_url": relay_url,
                "reason": reason,
                "phase": phase,
            }),
        );
        let _ = reconnect_gate.request_reconnect(outgoing_tx, reason);
        return;
    }
    if socket_has_current_token(
        router.relay_config_snapshot().relay_token.as_deref(),
        active_relay_token,
    ) {
        slice_activation.resume_pending(router, state, slice_activation_signal);
    }
}

/// A burst of inbound chunks may briefly outrun the writer; wait for it rather
/// than dropping a socket that is carrying a long transfer.
async fn queue_transport_receipt(tx: &mpsc::Sender<String>, receipt: String) -> bool {
    let Err(mpsc::error::TrySendError::Full(receipt)) = tx.try_send(receipt) else {
        return true;
    };
    crate::logging::warn_with_fields(
        "daemon.relay_client",
        "relay receipt queue full; waiting for the writer",
        serde_json::json!({ "capacity": tx.max_capacity() }),
    );
    matches!(
        timeout(RELAY_RECEIPT_STALL_LIMIT, tx.send(receipt)).await,
        Ok(Ok(()))
    )
}

fn abort_leased_projection_pump_task(task: &mut Option<JoinHandle<()>>) {
    if let Some(handle) = task.take() {
        handle.abort();
    }
}

async fn bounded_cloud_relay_refresh<F, E>(
    refresh: F,
    refresh_timeout: Duration,
) -> CloudRelayRefreshResult
where
    F: Future<Output = Result<(), E>>,
    E: ToString,
{
    match timeout(refresh_timeout, refresh).await {
        Ok(Ok(())) => CloudRelayRefreshResult::Refreshed,
        Ok(Err(error)) => CloudRelayRefreshResult::Failed(error.to_string()),
        Err(_) => CloudRelayRefreshResult::TimedOut,
    }
}

fn spawn_cloud_token_refresh(router: Arc<CommandRouter>, relay_url: String) -> JoinHandle<()> {
    tokio::spawn(async move {
        run_cloud_token_refresh(router.ensure_cloud_relay_connection(), relay_url).await;
    })
}

async fn run_cloud_token_refresh<F, E>(refresh: F, relay_url: String)
where
    F: Future<Output = Result<(), E>>,
    E: ToString,
{
    match bounded_cloud_relay_refresh(refresh, CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT).await {
        CloudRelayRefreshResult::Refreshed => {
            crate::logging::info_with_fields(
                "daemon.relay_client",
                "cloud relay token refresh completed",
                serde_json::json!({
                    "relay_url": relay_url,
                }),
            );
        }
        CloudRelayRefreshResult::Failed(error) => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "failed to refresh cloud relay token",
                serde_json::json!({
                    "relay_url": relay_url,
                    "error": error,
                }),
            );
            // Cloud refused with "retry in N seconds": holding this refresh's slot that
            // long keeps the next tick from asking again inside the same window.
            if let Some(wait) = cloud_retry_hint(&error) {
                sleep(wait).await;
            }
        }
        CloudRelayRefreshResult::TimedOut => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "cloud relay token refresh timed out",
                serde_json::json!({
                    "relay_url": relay_url,
                    "timeout_ms": CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT.as_millis(),
                }),
            );
        }
    }
}

fn spawn_managed_slice_token_refresh(
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    relay_url: String,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let refresh = async {
            let identity = router.managed_slice_relay_identity().ok_or_else(|| {
                DaemonError::LocalTransport {
                    operation: "refresh slice relay token",
                    message: "slice relay bootstrap identity is missing".to_string(),
                }
            })?;
            let slice_id = identity.slice_id;
            let owner_kernel_id = identity.owner_kernel_id;
            let owner_machine_id = identity.owner_machine_id;
            let config = router.relay_config_snapshot();
            let owner_public_key = state
                .read()
                .await
                .peer_public_key(&owner_kernel_id)
                .or_else(|| router.managed_slice_relay_owner_public_key())
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "refresh slice relay token",
                    message: "slice owner relay key is not known".to_string(),
                })?;
            let response = super::peer_client::send_peer_request_to_known_kernel_via_relay(
                &config,
                &state,
                chariox_relay::protocol::ClientTarget {
                    daemon_id: Some(owner_kernel_id.clone()),
                    daemon_alias: None,
                },
                &owner_public_key,
                crate::transport::relay_peer::RelayPeerRequest::RefreshManagedSliceRelayToken {
                    slice_id: slice_id.clone(),
                    owner_kernel_id: owner_kernel_id.clone(),
                    worker_kernel_id: config.daemon_id.clone(),
                },
            )
            .await?;
            match response {
                crate::transport::relay_peer::RelayPeerResponse::ManagedSliceRelayTokenRefreshed {
                    slice_id: refreshed_slice_id,
                    relay_token,
                    expires_at_ms,
                    relay_recovery_token,
                    recovery_expires_at_ms,
                    relay_peer_protocol_version,
                } if refreshed_slice_id == slice_id
                    && relay_peer_protocol_version
                        >= crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION =>
                {
                    router
                        .install_managed_slice_relay_token(
                            crate::runtime::router::ManagedSliceRelayTokenInstallRequest {
                                slice_id: slice_id.clone(),
                                owner_kernel_id: owner_kernel_id.clone(),
                                owner_machine_id: owner_machine_id.clone(),
                                relay_token: relay_token.into_inner(),
                                expires_at_ms,
                                relay_recovery_token: relay_recovery_token.into_inner(),
                                recovery_expires_at_ms,
                                owner_public_key,
                            },
                        )
                        .await
                }
                crate::transport::relay_peer::RelayPeerResponse::ManagedSliceRelayTokenFailed {
                    code,
                    retryable,
                } => Err(DaemonError::LocalTransport {
                    operation: "refresh slice relay token",
                    message: format!(
                        "slice owner rejected relay token refresh ({code}, retryable={retryable})"
                    ),
                }),
                _ => Err(DaemonError::LocalTransport {
                    operation: "refresh slice relay token",
                    message: "slice owner returned an incompatible relay token response"
                        .to_string(),
                }),
            }
        };
        match bounded_cloud_relay_refresh(refresh, CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT).await {
            CloudRelayRefreshResult::Refreshed => {
                crate::logging::info_with_fields(
                    "daemon.relay_client",
                    "managed slice relay token refresh completed",
                    serde_json::json!({ "relay_url": relay_url }),
                );
            }
            CloudRelayRefreshResult::Failed(error) => {
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "failed to refresh managed slice relay token",
                    serde_json::json!({ "relay_url": relay_url, "error": error }),
                );
            }
            CloudRelayRefreshResult::TimedOut => {
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "managed slice relay token refresh timed out",
                    serde_json::json!({
                        "relay_url": relay_url,
                        "timeout_ms": CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT.as_millis(),
                    }),
                );
            }
        }
    })
}

// MP-08/MP-10/MP-11: reject an obsolete home before settling token confirmation.
fn spawn_leased_projection_pump(
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    outgoing_tx: RelayOutgoingSender,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        await_leased_projection_pump(
            pump_leased_projection_events(&router, &state, &outgoing_tx),
            RELAY_HEARTBEAT_APP_WORK_SLOW_THRESHOLD,
        )
        .await;
    })
}

async fn await_leased_projection_pump<F>(pump: F, slow_threshold: Duration)
where
    F: Future<Output = ()>,
{
    let started = Instant::now();
    pump.await;
    let elapsed = started.elapsed();
    if elapsed >= slow_threshold {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "leased projection pump completed slowly",
            serde_json::json!({
                "elapsed_ms": elapsed.as_millis(),
                "slow_threshold_ms": slow_threshold.as_millis(),
            }),
        );
    }
}

async fn disconnect_relay(
    state: &Arc<RwLock<RelayClientState>>,
    reason: &str,
    presence: Option<&CloudPresencePublisher>,
) {
    if let Some(presence) = presence {
        publish_offline_and_set_disconnected(presence, state, reason).await;
    } else {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "relay socket disconnected",
            serde_json::json!({
                "reason": reason,
            }),
        );
        let _ = super::connection_state::set_disconnected(state).await;
    }
}

async fn disconnect_relay_transient(
    state: &Arc<RwLock<RelayClientState>>,
    reason: &str,
    presence: Option<&CloudPresencePublisher>,
) {
    if let Some(presence) = presence {
        publish_transient_offline_and_set_disconnected(presence, state, reason).await;
    } else {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "relay socket disconnected",
            serde_json::json!({
                "reason": reason,
            }),
        );
        let _ = super::connection_state::set_disconnected(state).await;
    }
}

async fn run_daemon_relay_connector_inner(
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    shutdown: &mut watch::Receiver<bool>,
    static_relay: Option<StaticRelayConfig>,
    presence: Option<&CloudPresencePublisher>,
    network: NetworkPathWatch,
) {
    let mut path = PathFollower::new(network);
    let event_runtime = match RelayEventRuntime::new(router.relay_event_counter_path()) {
        Ok(runtime) => Arc::new(runtime),
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "failed to initialize relay event id allocator",
                serde_json::json!({
                    "error": error.to_string(),
                }),
            );
            return;
        }
    };
    let command_result_cache_path = router
        .relay_event_counter_path()
        .with_file_name("relay-command-results.jsonl");
    let command_result_cache =
        match CommandResultCache::new_with_persistent_path(command_result_cache_path) {
            Ok(cache) => Arc::new(cache),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "failed to initialize relay command result cache",
                    serde_json::json!({
                        "error": error.to_string(),
                    }),
                );
                return;
            }
        };
    // Opened with every start, not with the first forwarded request: that also takes the words of calls out of the
    // receipts an older version left (row 1936).
    let ledger_owner = Arc::clone(&router);
    tokio::task::spawn_blocking(move || {
        ledger_owner.kernel_gateway().ledger();
    });
    let command_sequence = Arc::new(AtomicU64::new(1));
    let local_browser = LocalBrowserDirect::new(
        Arc::clone(&router),
        Arc::clone(&command_sequence),
        Arc::clone(&event_runtime),
        Arc::clone(&command_result_cache),
        shutdown.clone(),
    );
    let _local_ui = local_browser.start_local_ui_from_env().await;
    if let Some(presence) = presence {
        local_browser.presence.get_or_init(|| presence.direct());
        local_browser::signal::start(Arc::clone(&local_browser));
    }
    // Clone lock-free handles once before the loop so heartbeats and control paths never wait on `state`.
    let (peer_direct, slice_activation_signal) = {
        let mut guard = state.write().await;
        guard.router_weak = Some(Arc::downgrade(&router));
        (
            Arc::clone(&guard.peer_direct),
            guard.managed_slice_activation_signal(),
        )
    };
    if static_relay.is_none() {
        tokio::spawn(direct_signal::serve(
            Arc::clone(&router),
            Arc::clone(&state),
            shutdown.clone(),
        ));
    }
    // Rows 2074 & 2138: watch relay settings so idle and backoff waits end as soon as they change.
    let mut settings = if static_relay.is_none() {
        RelaySettingsFollower::observe(&router)
    } else {
        RelaySettingsFollower::static_relay()
    };
    let mut missing_relay_config_reported = false;
    let mut reconnect_attempt = 0_u32;
    let mut token_refresh_failures = 0_u32;
    let mut refused: Option<RefusedCredentials> = None;
    let mut refused_failures = 0_u32;
    let mut refresh_error: Option<String> = None;
    let mut web_older = web_older::WebOlderWatch::default();
    let mut fetch_lease_key = true;
    let mut drop_backoff = DropBackoff::default();
    let mut registration_backoff = registration::RefusalBackoff::default();

    'connector: loop {
        if *shutdown.borrow() {
            disconnect_relay(&state, "shutdown before relay connect", presence).await;
            break 'connector;
        }
        // A wait ended because the machine moved to another network: what failed on the old path
        // says nothing about the new one, so renewal and reconnect start over without delay.
        if path.take_change() {
            crate::runtime::cloud_api_client::reset_cloud_json_agent();
            crate::outbound_dial::clear_connected_addresses();
            crate::logging::info_with_fields(
                "daemon.relay_client",
                "network path changed; renewing and reconnecting now",
                serde_json::json!({
                    "reconnect_attempt": reconnect_attempt,
                    "token_refresh_failures": token_refresh_failures,
                    "refused_failures": refused_failures,
                }),
            );
            reconnect_attempt = 0;
            token_refresh_failures = 0;
            refused_failures = 0;
            refresh_error = None;
            drop_backoff = DropBackoff::default();
            registration_backoff = registration::RefusalBackoff::default();
        }
        // Row 2138: a change of the relay settings means what failed on the old relay/token says
        // nothing about the new one, so renewal and reconnect start over without delay.
        if settings.take_change() {
            crate::logging::info_with_fields(
                "daemon.relay_client",
                "relay settings changed; reconnecting now",
                serde_json::json!({
                    "reconnect_attempt": reconnect_attempt,
                    "token_refresh_failures": token_refresh_failures,
                    "refused_failures": refused_failures,
                }),
            );
            reconnect_attempt = 0;
            token_refresh_failures = 0;
            refused_failures = 0;
            refresh_error = None;
            drop_backoff = DropBackoff::default();
            registration_backoff = registration::RefusalBackoff::default();
        }
        // Every pass starts disconnected: before a first connect, after a failed one, and while
        // waiting for a token or a relay configuration. The list shows what the kernel remembers
        // and ages it, whatever stalls the connect.
        if owns_remote_inventory(&router, &static_relay) {
            retain_remembered_remote_machines(&router);
        }

        if static_relay.is_none() {
            let config = router.relay_config_snapshot();
            settings.note_seen(&config);
            if should_refresh_cloud_relay(&config) {
                let cloud_refresh_started = Instant::now();
                match bounded_cloud_relay_refresh(
                    router.ensure_cloud_relay_connection_replacing(grant_to_replace(
                        refused.as_ref(),
                        &config,
                        &mut fetch_lease_key,
                    )),
                    CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT,
                )
                .await
                {
                    CloudRelayRefreshResult::Refreshed => {
                        refresh_error = None;
                        web_older.ended(&router, &state).await;
                        crate::logging::info_with_fields(
                            "daemon.startup",
                            "cloud relay profile hydrated",
                            serde_json::json!({
                                "refresh_ms": cloud_refresh_started.elapsed().as_millis(),
                            }),
                        );
                    }
                    CloudRelayRefreshResult::Failed(error) => {
                        refresh_error = Some(error.clone());
                        crate::logging::warn_with_fields(
                            "daemon.relay_client",
                            "failed to refresh cloud relay token",
                            serde_json::json!({
                                "refresh_ms": cloud_refresh_started.elapsed().as_millis(),
                                "error": error,
                            }),
                        );
                    }
                    CloudRelayRefreshResult::TimedOut => {
                        crate::logging::warn_with_fields(
                            "daemon.relay_client",
                            "cloud relay token refresh timed out before connect",
                            serde_json::json!({
                                "refresh_ms": cloud_refresh_started.elapsed().as_millis(),
                                "timeout_ms": CLOUD_RELAY_TOKEN_REFRESH_TIMEOUT.as_millis(),
                            }),
                        );
                    }
                }
            } else {
                web_older.ended(&router, &state).await;
            }
            let config = router.relay_config_snapshot();
            if let Some(problem) =
                cloud_relay_token_unusable(&config, crate::session::unix_epoch_ms())
            {
                let daemon_id = router.relay_daemon_id();
                let delay = token_renewal_retry_delay(
                    &daemon_id,
                    token_refresh_failures,
                    refresh_error.as_deref(),
                );
                let relay_url = config
                    .cloud_relay
                    .as_ref()
                    .map(|profile| profile.relay_url.clone())
                    .unwrap_or_default();
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "cloud relay token is unusable and could not be renewed; retrying the renewal",
                    serde_json::json!({
                        "relay_url": relay_url,
                        "reason": problem.reason(),
                        "retry_ms": delay.as_millis(),
                        "failures": token_refresh_failures,
                    }),
                );
                // Recorded before the offline report, which carries it to the web.
                if refresh_error
                    .as_deref()
                    .is_some_and(web_older::says_web_is_older)
                {
                    web_older.stands(&router, &state, &relay_url, delay).await;
                }
                if token_refresh_failures == 0 {
                    disconnect_relay(&state, problem.reason(), presence).await;
                }
                record_relay_reconnect(&router, &relay_url, problem.reason(), delay);
                token_refresh_failures = token_refresh_failures.saturating_add(1);
                if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay).await {
                    break 'connector;
                }
                continue;
            }
            token_refresh_failures = 0;
            match router
                .activate_managed_slice_recovery_connection(crate::session::unix_epoch_ms())
                .await
            {
                Ok(true) => crate::logging::info_with_fields(
                    "daemon.relay_client",
                    "activated managed slice relay recovery credential",
                    serde_json::json!({}),
                ),
                Ok(false) => {}
                Err(error) => crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "managed slice relay recovery credential is unavailable",
                    serde_json::json!({ "error": error.to_string() }),
                ),
            }
        }

        let (relay_url, mut active_relay_token, heartbeat) = {
            let config = router.relay_config_snapshot();
            settings.note_seen(&config);
            if let Some(static_relay) = static_relay.as_ref() {
                (
                    static_relay.relay_url.clone(),
                    static_relay.relay_token.clone(),
                    Duration::from_millis(config.relay_heartbeat_ms),
                )
            } else {
                match (config.relay_url.clone(), config.relay_token.clone()) {
                    (Some(relay_url), Some(relay_token)) => (
                        relay_url,
                        relay_token,
                        Duration::from_millis(config.relay_heartbeat_ms),
                    ),
                    _ => {
                        if !missing_relay_config_reported {
                            match missing_relay_config_disposition(&config) {
                                MissingRelayConfigDisposition::CloudUnavailable => {
                                    disconnect_relay(
                                        &state,
                                        "relay configuration unavailable",
                                        presence,
                                    )
                                    .await;
                                }
                                MissingRelayConfigDisposition::LocalIdle => {
                                    crate::logging::info_with_fields(
                                        "daemon.relay_client",
                                        "relay connector idle",
                                        serde_json::json!({
                                            "reason": "relay configuration unavailable",
                                        }),
                                    );
                                    super::connection_state::set_disconnected(&state).await;
                                }
                            }
                            missing_relay_config_reported = true;
                        } else {
                            super::connection_state::set_disconnected(&state).await;
                        }
                        let wait = sleep(match missing_relay_config_disposition(&config) {
                            MissingRelayConfigDisposition::CloudUnavailable => {
                                CLOUD_RELAY_CONFIG_RETRY
                            }
                            MissingRelayConfigDisposition::LocalIdle => IDLE_PASS_INTERVAL,
                        });
                        tokio::pin!(wait);
                        loop {
                            let watch_settings = settings.has_watcher();
                            tokio::select! {
                                changed = shutdown.changed() => {
                                    if changed.is_ok() && *shutdown.borrow() {
                                        disconnect_relay(
                                            &state,
                                            "shutdown while relay configuration unavailable",
                                            presence,
                                        )
                                        .await;
                                        break 'connector;
                                    }
                                }
                                _ = &mut wait => break,
                                // A change made since this pass read the settings is kept for here.
                                changed = settings.next_change(), if watch_settings => {
                                    if changed {
                                        break;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                }
            }
        };
        missing_relay_config_reported = false;

        if refused
            .as_ref()
            .is_some_and(|refused| refused.matches(&relay_url, &active_relay_token))
        {
            let daemon_id = router.relay_daemon_id();
            let delay =
                token_renewal_retry_delay(&daemon_id, refused_failures, refresh_error.as_deref());
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "relay refused this token; waiting for a renewed one",
                serde_json::json!({
                    "relay_url": relay_url,
                    "retry_ms": delay.as_millis(),
                    "failures": refused_failures,
                }),
            );
            record_relay_reconnect(&router, &relay_url, "relay refused the token", delay);
            refused_failures = refused_failures.saturating_add(1);
            if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay).await {
                break 'connector;
            }
            continue;
        }
        refused = None;
        refused_failures = 0;

        crate::logging::info_with_fields(
            "daemon.relay_client",
            "attempting relay connection",
            serde_json::json!({
                "relay_url": relay_url,
            }),
        );
        let connect_started = Instant::now();
        let connecting = relay_url.clone();
        let connected = socket_thread::spawn(async move {
            timeout(
                RELAY_CONNECT_TIMEOUT,
                crate::transport::relay_socket_connect::connect_binary_events(&connecting),
            )
            .await
            .ok()
        })
        .await;
        // The socket runtime lives as long as the process, so its connect task
        // ends only with a result or the deadline.
        match connected.ok().flatten() {
            None => {
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "relay socket connect timed out",
                    serde_json::json!({
                        "relay_url": relay_url,
                        "connect_ms": connect_started.elapsed().as_millis(),
                        "timeout_ms": RELAY_CONNECT_TIMEOUT.as_millis(),
                    }),
                );
                disconnect_relay_transient(&state, "relay connect timed out", presence).await;
                let daemon_id = router.relay_daemon_id();
                let delay = relay_reconnect_delay(&daemon_id, reconnect_attempt);
                record_relay_reconnect(&router, &relay_url, "relay connect timed out", delay);
                reconnect_attempt = reconnect_attempt.saturating_add(1);
                if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay).await {
                    break 'connector;
                }
                continue;
            }
            Some(Ok((socket, handshake))) => {
                let socket_local = network_path::socket_local_ip(&socket);
                let binary_events =
                    crate::transport::relay_socket_connect::binary_events_accepted(&handshake);
                let binary_requests =
                    crate::transport::relay_socket_connect::binary_requests_accepted(&handshake);
                let binary_peer = binary_requests
                    && crate::transport::relay_socket_connect::binary_peer_accepted(&handshake);
                // A relay that reassembles chunked uploads answers the offer; an older one does not.
                let upload_chunks =
                    crate::transport::relay_socket_connect::upload_chunks_accepted(&handshake);
                let connect_ms = connect_started.elapsed().as_millis();
                crate::logging::info_with_fields(
                    "daemon.relay_client",
                    "relay socket connected",
                    serde_json::json!({
                        "relay_url": relay_url,
                        "connect_ms": connect_ms,
                        "upload_chunks": upload_chunks,
                        "binary_requests": binary_requests,
                        "binary_peer": binary_peer,
                    }),
                );
                let registration_started = Instant::now();
                let (writer, reader) = socket.split();
                let (outgoing_tx, priority_outgoing_rx, event_outgoing_rx) =
                    RelayOutgoingSender::channel(RELAY_OUTGOING_QUEUE_LIMIT);
                let reconnect_gate = Arc::new(RelayReconnectGate::default());
                let (pong_tx, pong_rx) = mpsc::channel::<Vec<u8>>(RELAY_OUTGOING_QUEUE_LIMIT);
                let (transport_receipt_tx, transport_receipt_rx) =
                    mpsc::channel::<String>(chariox_relay::frame_transport::MAX_UNACKED_FRAMES);
                let mut relay_frames = chariox_relay::frame_transport::FrameReceiver::default();
                let (upload_receipt_tx, upload_receipt_rx) =
                    mpsc::channel::<(u32, u32)>(chariox_relay::frame_transport::MAX_UNACKED_FRAMES);
                let (mut inbound, mut reader_end, reader_task) = socket_thread::spawn_reader(
                    reader,
                    pong_tx,
                    upload_chunks.then_some(upload_receipt_tx),
                    RELAY_READ_IDLE_TIMEOUT,
                );
                let (writer_done_tx, mut writer_done_rx) = oneshot::channel::<()>();
                let writer_closing = Arc::clone(&outgoing_tx.closing);
                let writer_notes = Arc::clone(&outgoing_tx.notes);
                let writer_task = socket_thread::spawn(async move {
                    writer::run_relay_writer(
                        writer,
                        priority_outgoing_rx,
                        event_outgoing_rx,
                        pong_rx,
                        transport_receipt_rx,
                        upload_chunks.then_some(upload_receipt_rx),
                        binary_events,
                        binary_requests,
                        binary_peer,
                        writer_closing,
                        writer_notes,
                    )
                    .await;
                    let _ = writer_done_tx.send(());
                });
                let subscription_tasks: RelaySubscriptionTasks =
                    Arc::new(Mutex::new(BTreeMap::new()));
                let daemon_id = router.relay_daemon_id();
                let mut published_accounts = router.provider_account_generation();
                let mut registration = router.relay_registration();
                if static_relay.is_some() {
                    registration.auth_token = active_relay_token.clone();
                }
                let mut registration_template = registration.clone();
                let mut registration_refresh = tokio::task::JoinSet::new();
                let register = crate::transport::relay_socket_connect::daemon_register(
                    &relay_url,
                    &handshake,
                    registration,
                    &router.relay_private_key(),
                )
                .map_err(|error| error.to_string());
                let sent = register.and_then(|register| {
                    send_outgoing_envelope(&outgoing_tx, register)
                        .map_err(|_| "failed to send relay registration".to_string())
                });
                let registration = match sent {
                    Err(reason) => Some(Err(reason)),
                    Ok(()) => {
                        crate::logging::info_with_fields(
                            "daemon.relay_client",
                            "relay register sent",
                            serde_json::json!({
                                "relay_url": relay_url,
                                "connect_ms": connect_ms,
                                "registration_send_ms": registration_started.elapsed().as_millis(),
                                "connect_to_registration_ms": connect_started.elapsed().as_millis(),
                            }),
                        );
                        registration::await_registration(
                            &mut inbound,
                            &mut reader_end,
                            &mut writer_done_rx,
                            shutdown,
                        )
                        .await
                    }
                };
                match registration {
                    None => {
                        // The relay may have read the registration already.
                        write_last_close(
                            &outgoing_tx,
                            &mut writer_done_rx,
                            crate::hot_reload::handing_over(),
                        )
                        .await;
                        writer_task.abort();
                        break 'connector;
                    }
                    Some(Err(reason)) => {
                        writer_task.abort();
                        drop(reader_task);
                        if registration::is_transient_registration_disconnect(&reason) {
                            disconnect_relay_transient(&state, &reason, presence).await;
                            let delay = relay_reconnect_delay(&daemon_id, reconnect_attempt);
                            record_relay_reconnect(&router, &relay_url, &reason, delay);
                            reconnect_attempt = reconnect_attempt.saturating_add(1);
                            if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay)
                                .await
                            {
                                break 'connector;
                            }
                            continue;
                        }
                        let token_refused = relay_refused_token(&reason);
                        if token_refused {
                            refused =
                                Some(RefusedCredentials::new(&relay_url, &active_relay_token));
                        }
                        let (delay, changed) = registration_backoff
                            .record(&router, &state, &relay_url, reason, token_refused)
                            .await;
                        if let Some(presence) = presence.filter(|_| changed) {
                            presence.publish(false, "relay registration refused");
                        }
                        if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay).await
                        {
                            break 'connector;
                        }
                        continue;
                    }
                    Some(Ok(())) => {
                        registration_backoff = registration::RefusalBackoff::default();
                        local_browser.warm_direct_endpoint(relay_url.clone());
                    }
                }
                let replayed_display_tunnel_count =
                    match set_connected(&state, outgoing_tx.clone(), relay_url.clone()).await {
                        Ok(count) => count,
                        Err(error) => {
                            writer_task.abort();
                            disconnect_relay_transient(&state, &error, presence).await;
                            let delay = relay_reconnect_delay(&daemon_id, reconnect_attempt);
                            record_relay_reconnect(&router, &relay_url, &error, delay);
                            reconnect_attempt = reconnect_attempt.saturating_add(1);
                            if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay)
                                .await
                            {
                                break 'connector;
                            }
                            continue;
                        }
                    };
                if static_relay.is_none() {
                    let speech =
                        super::peer_events::speech_link(&router, &state, outgoing_tx.clone());
                    state.write().await.speech = Some(speech);
                }
                router
                    .transport_health_store()
                    .record_relay_connected(&relay_url);
                router
                    .runtime_state()
                    .retry_pending_slice_observation_revocations();
                router.runtime_state().peer_links_restored();
                peer_direct.notify_relay_identity_refreshed();
                let mut slice_activation = ManagedSliceActivationConfirmation::default();
                if static_relay.is_none()
                    && socket_has_current_token(
                        router.relay_config_snapshot().relay_token.as_deref(),
                        &active_relay_token,
                    )
                {
                    slice_activation.resume_pending(&router, &state, &slice_activation_signal);
                }
                if replayed_display_tunnel_count > 0 {
                    crate::logging::info_with_fields(
                        "daemon.relay_client",
                        "replayed display tunnels after relay reconnect",
                        serde_json::json!({
                            "relay_url": relay_url,
                            "display_tunnel_count": replayed_display_tunnel_count,
                        }),
                    );
                }
                reconnect_attempt = 0;
                let connected_at = Instant::now();
                if let Some(presence) = presence {
                    presence.update_registration(&registration_template);
                    presence.publish(true, "relay registration accepted");
                }
                let mut cloud_presence_schedule =
                    CloudPresencePublishSchedule::new(Instant::now(), &daemon_id);
                // Row 1625: a rename of the computer wakes the connector immediately so the new
                // machine name reaches the relay and Cloud without waiting for the next heartbeat.
                let mut published_machine_name = router.machine_name();
                let mut config_change_sequence = router.config_change_sequence();
                let refresh_remote_inventory = owns_remote_inventory(&router, &static_relay);
                if refresh_remote_inventory {
                    router.remote_relay_inventory_link_up();
                }
                let mut inventory_refresh_task = refresh_remote_inventory
                    .then(|| spawn_remote_inventory_projection_refresh(Arc::clone(&router)));
                struct AbortFlushOnDrop(Option<JoinHandle<()>>);
                impl Drop for AbortFlushOnDrop {
                    fn drop(&mut self) {
                        if let Some(handle) = self.0.take() {
                            handle.abort();
                        }
                    }
                }
                let mut account_rename_flush_task = AbortFlushOnDrop(
                    if router
                        .runtime_state()
                        .provider_account_profile_registry()
                        .pending_account_renames()
                        .is_ok_and(|pending| !pending.is_empty())
                        || router
                            .runtime_state()
                            .provider_account_profile_registry()
                            .pending_claude_mode_updates()
                            .is_ok_and(|pending| !pending.is_empty())
                    {
                        let state = router.runtime_state().clone();
                        Some(tokio::spawn(async move {
                            state.flush_pending_account_renames().await;
                            state.flush_pending_account_claude_modes().await;
                        }))
                    } else {
                        None
                    },
                );
                let mut heartbeat_interval = tokio::time::interval(heartbeat);
                heartbeat_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let mut token_refresh_interval =
                    tokio::time::interval(CLOUD_RELAY_TOKEN_REFRESH_CHECK_INTERVAL);
                token_refresh_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
                let mut token_refresh_task = None;
                let mut leased_projection_pump_task = None;
                let mut heartbeat_tick: u64 = 0;
                let mut clients_were_attached = false;
                let mut payload_tasks = IncomingEnvelopeTasks::default();
                let reconnect_reason = loop {
                    tokio::select! {
                        changed = shutdown.changed() => {
                            if changed.is_ok() && *shutdown.borrow() {
                                // A hot reload is back within about a second: the relay
                                // tells this kernel's browsers to retry soon.
                                write_last_close(
                                    &outgoing_tx,
                                    &mut writer_done_rx,
                                    crate::hot_reload::handing_over(),
                                )
                                .await;
                                abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                                abort_inventory_refresh_task(&mut inventory_refresh_task);
                                payload_tasks.shutdown().await;
                                abort_subscription_tasks(&router, &subscription_tasks).await;
                                writer_task.abort();
                                // The kernel log names which stop this is: a restart comes back by itself.
                                // Cloud's presence request carries only online and the registration.
                                let reason = if crate::hot_reload::handing_over() {
                                    "kernel restarting (hot reload)"
                                } else {
                                    "daemon shutting down"
                                };
                                disconnect_relay(&state, reason, presence).await;
                                break 'connector;
                            }
                        }
                        // At capacity, leave data in the wire window and withhold
                        // its receipts. The reader still handles socket control.
                        Some(message) = inbound.recv(), if payload_tasks.has_capacity() => {
                            let (payload, receipt) = match message {
                                Message::Text(payload) => relay_frames.receive(&payload).unwrap_or_else(|_| (
                                    Some("{\"kind\":\"close\",\"reason\":\"invalid relay transport frame\"}".to_string()), None)),
                                binary => binary_request::payload(&mut relay_frames, binary, binary_requests, binary_peer),
                            };
                            if let Some(payload) = payload {
                                if let Err(error) = payload_tasks.spawn(
                                    IncomingEnvelopeContext {
                                        router: &router,
                                        command_sequence: &command_sequence,
                                        state: &state,
                                        outgoing_tx: &outgoing_tx,
                                        subscription_tasks: &subscription_tasks,
                                        event_runtime: &event_runtime,
                                        command_result_cache: &command_result_cache,
                                        reconnect_gate: &reconnect_gate,
                                        local_browser: &local_browser,
                                    },
                                    static_relay.is_none().then_some((
                                        relay_url.clone(),
                                        active_relay_token.clone(),
                                    )),
                                    payload,
                                ) {
                                    break Err(error);
                                }
                            }
                            if let Some(receipt) = receipt {
                                if !queue_transport_receipt(&transport_receipt_tx, receipt).await {
                                    abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                                    abort_inventory_refresh_task(&mut inventory_refresh_task);
                                    payload_tasks.shutdown().await;
                                    abort_subscription_tasks(&router, &subscription_tasks).await;
                                    writer_task.abort();
                                    disconnect_relay_transient(&state, "relay receipt writer stalled", presence).await;
                                    break Ok("relay receipt writer stalled");
                                }
                            }
                        }
                        ended = &mut reader_end => {
                            let reason = match ended {
                                Ok(socket_thread::ReaderEnd::SocketClose(frame)) => {
                                    if frame.as_ref().is_some_and(|frame| relay_refused_token(&frame.reason)) {
                                        refused = Some(RefusedCredentials::new(
                                            &relay_url,
                                            &active_relay_token,
                                        ));
                                    }
                                    if frame.as_ref().is_some_and(reply_queue_full_close) {
                                        state.write().await.record_reply_queue_closed(&relay_url);
                                        "relay reply queue was full"
                                    } else {
                                        "relay close frame received"
                                    }
                                }
                                Ok(socket_thread::ReaderEnd::RelayClose(reason)) => {
                                    break Err(DaemonError::LocalTransport {
                                        operation: "relay closed connection",
                                        message: reason,
                                    });
                                }
                                Ok(socket_thread::ReaderEnd::Failed(reason)) => reason,
                                Err(_) => "relay read failed or ended",
                            };
                            abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                            abort_inventory_refresh_task(&mut inventory_refresh_task);
                            payload_tasks.shutdown().await;
                            abort_subscription_tasks(&router, &subscription_tasks).await;
                            writer_task.abort();
                            disconnect_relay_transient(&state, reason, presence).await;
                            break Ok(reason);
                        }
                        handled = payload_tasks.next(), if !payload_tasks.is_empty() => {
                            if let Some(Err(error)) = handled {
                                break Err(error);
                            }
                        }
                        writer_done = &mut writer_done_rx => {
                            let _ = writer_done;
                            let (reason, refusal) =
                                writer_end_reason(&state, &relay_url, &mut reader_end).await;
                            if refusal && refused.is_none() {
                                refused = Some(RefusedCredentials::new(
                                    &relay_url,
                                    &active_relay_token,
                                ));
                            }
                            abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                            abort_inventory_refresh_task(&mut inventory_refresh_task);
                            payload_tasks.shutdown().await;
                            abort_subscription_tasks(&router, &subscription_tasks).await;
                            writer_task.abort();
                            disconnect_relay_transient(&state, reason, presence).await;
                            break Ok(reason);
                        }
                        moved = path.next_change(), if path.alive() => {
                            // Row 1086: the machine moved to another network. A socket still on the old
                            // address would only end at the read timeout; replace it now. A change that
                            // leaves this socket's address in place is no reason to reconnect.
                            if moved && socket_local.is_some_and(|local| path.current().moved_away_from(local)) {
                                crate::runtime::cloud_api_client::reset_cloud_json_agent();
                                crate::outbound_dial::clear_connected_addresses();
                                crate::logging::info_with_fields(
                                    "daemon.relay_client",
                                    "relay socket left the network path; reconnecting now",
                                    serde_json::json!({ "relay_url": relay_url }),
                                );
                                abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                                abort_inventory_refresh_task(&mut inventory_refresh_task);
                                payload_tasks.shutdown().await;
                                abort_subscription_tasks(&router, &subscription_tasks).await;
                                writer_task.abort();
                                disconnect_relay_transient(&state, NETWORK_PATH_CHANGED, presence).await;
                                break Ok(NETWORK_PATH_CHANGED);
                            }
                        }
                        _ = token_refresh_interval.tick() => {
                            if static_relay.is_some() {
                                continue;
                            }
                            if router.cloud_relay_token_refresh_due()
                                && should_start_cloud_token_refresh(token_refresh_task.as_ref())
                            {
                                token_refresh_task = Some(spawn_cloud_token_refresh(
                                    Arc::clone(&router),
                                    relay_url.clone(),
                                ));
                            } else if router.managed_slice_relay_token_refresh_due()
                                && should_start_cloud_token_refresh(token_refresh_task.as_ref())
                            {
                                token_refresh_task = Some(spawn_managed_slice_token_refresh(
                                    Arc::clone(&router),
                                    Arc::clone(&state),
                                    relay_url.clone(),
                                ));
                            }
                            reauthenticate_dynamic_relay_and_resume_slice_activation(
                                &router,
                                &state,
                                &peer_direct,
                                &slice_activation_signal,
                                &daemon_id,
                                &relay_url,
                                &mut active_relay_token,
                                &registration_template,
                                &outgoing_tx,
                                &reconnect_gate,
                                presence,
                                &mut slice_activation,
                                "token_refresh",
                            )
                            .await;
                        }
                        _ = router.wait_for_config_change_after(config_change_sequence) => {
                            config_change_sequence = router.config_change_sequence();
                            let current_machine_name = router.machine_name();
                            if current_machine_name != published_machine_name
                                && registration_refresh.is_empty()
                            {
                                let accounts = router.provider_account_generation();
                                let router = Arc::clone(&router);
                                registration_refresh.spawn_blocking(move || {
                                    (router.relay_registration(), accounts, current_machine_name)
                                });
                            }
                            if static_relay.is_none() {
                                reauthenticate_dynamic_relay_and_resume_slice_activation(
                                    &router,
                                    &state,
                                    &peer_direct,
                                    &slice_activation_signal,
                                    &daemon_id,
                                    &relay_url,
                                    &mut active_relay_token,
                                    &registration_template,
                                    &outgoing_tx,
                                    &reconnect_gate,
                                    presence,
                                    &mut slice_activation,
                                    "config_change",
                                )
                                .await;
                            }
                        }
                        _ = slice_activation_signal.notified(), if static_relay.is_none() => {
                            reauthenticate_dynamic_relay_and_resume_slice_activation(
                                &router,
                                &state,
                                &peer_direct,
                                &slice_activation_signal,
                                &daemon_id,
                                &relay_url,
                                &mut active_relay_token,
                                &registration_template,
                                &outgoing_tx,
                                &reconnect_gate,
                                presence,
                                &mut slice_activation,
                                "slice_activation_staged",
                            )
                            .await;
                        }
                        Some(refreshed) = registration_refresh.join_next(), if !registration_refresh.is_empty() => {
                            match refreshed {
                                Ok((registration, generation, name)) => {
                                    published_accounts = generation;
                                    published_machine_name = name;
                                    if registration_changed(&registration_template, &registration) {
                                        registration_template = registration;
                                        if let Some(presence) = presence {
                                            presence.update_registration(&registration_template);
                                            presence.publish(true, "relay registration changed");
                                        }
                                        let mut pushed = registration_template.clone();
                                        pushed.auth_token = active_relay_token.clone();
                                        if send_outgoing_envelope(
                                            &outgoing_tx,
                                            RelayEnvelope::DaemonHeartbeat {
                                                daemon_id: daemon_id.clone(),
                                                registration: Some(pushed),
                                            },
                                        )
                                        .is_err()
                                        {
                                            abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                                            abort_inventory_refresh_task(&mut inventory_refresh_task);
                                            break Ok("relay heartbeat channel closed");
                                        }
                                    }
                                }
                                Err(error) => crate::logging::warn_with_fields(
                                    "daemon.relay_client", "relay registration refresh failed; retrying",
                                    serde_json::json!({ "error": error.to_string() }),
                                ),
                            }
                        }
                        _ = heartbeat_interval.tick() => {
                            heartbeat_tick = heartbeat_tick.wrapping_add(1);
                            let accounts = router.provider_account_generation();
                            let cloud_presence_due = presence.is_some()
                                && cloud_presence_schedule.claim_publish_if_due(Instant::now());
                            let mut heartbeat_registration = None;
                            if let Some(refreshed) = registration_refresh.try_join_next() {
                                match refreshed {
                                    Ok((registration, generation, name)) => {
                                        published_accounts = generation;
                                        published_machine_name = name;
                                        // An account registry write that changed nothing the relay
                                        // and Cloud see is not re-sent (20A7 11-29: every few seconds).
                                        if registration_changed(&registration_template, &registration) {
                                            registration_template = registration;
                                            if let Some(presence) = presence {
                                                presence.update_registration(&registration_template);
                                                presence.publish(true, "relay registration changed");
                                            }
                                            heartbeat_registration = Some(registration_template.clone());
                                        }
                                    }
                                    Err(error) => crate::logging::warn_with_fields(
                                        "daemon.relay_client", "relay registration refresh failed; retrying",
                                        serde_json::json!({ "error": error.to_string() }),
                                    ),
                                }
                            }
                            let current_machine_name = router.machine_name();
                            if (cloud_presence_due || accounts != published_accounts
                                || current_machine_name != published_machine_name)
                                && registration_refresh.is_empty()
                            {
                                let router = Arc::clone(&router);
                                // It reads stores and files: off the connector's async workers.
                                registration_refresh.spawn_blocking(move || {
                                    (router.relay_registration(), accounts, current_machine_name)
                                });
                            }
                            if static_relay.is_none() {
                                let config = router.relay_config_snapshot();
                                match dynamic_relay_heartbeat_registration(
                                    &relay_url,
                                    &mut active_relay_token,
                                    &config,
                                    || std::future::ready(registration_template.clone()),
                                )
                                .await
                                {
                                    Ok(Some(registration)) => {
                                        // In-place token rotation stays on this connection; record
                                        // it so a later drop on this token still backs off.
                                        settings.note_seen(&config);
                                        heartbeat_registration = Some(registration);
                                        crate::logging::info_with_fields(
                                            "daemon.relay_client",
                                            "relay socket reauthentication queued",
                                            serde_json::json!({
                                                "relay_url": relay_url,
                                                "phase": "heartbeat",
                                            }),
                                        );
                                        if let Some(presence) = presence {
                                            presence.publish(true, "relay reauthenticated");
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(reason) => {
                                        crate::logging::warn_with_fields(
                                            "daemon.relay_client",
                                            "relay socket reconnect requested",
                                            serde_json::json!({
                                                "relay_url": relay_url,
                                                "reason": reason,
                                                "phase": "heartbeat",
                                            }),
                                        );
                                        // Keep heartbeats flowing while in-flight work drains.
                                        let _ = reconnect_gate.request_reconnect(&outgoing_tx, reason);
                                    }
                                }
                            }
                            if let Some(registration) = heartbeat_registration.as_mut() {
                                registration.auth_token = active_relay_token.clone();
                            }
                            if refresh_remote_inventory {
                                // Local clients and relay clients alike: either one following
                                // the machine list keeps it fresh.
                                let attached = router.remote_machines_watched()
                                    || !subscription_tasks.lock().await.is_empty();
                                let due = remote_inventory_refresh_due(
                                    heartbeat_tick,
                                    &mut inventory_refresh_task,
                                );
                                if inventory_refresh_wanted(
                                    attached,
                                    clients_were_attached,
                                    due,
                                    inventory_refresh_task.is_none(),
                                ) {
                                    inventory_refresh_task = Some(
                                        spawn_remote_inventory_projection_refresh(
                                            Arc::clone(&router),
                                        )
                                    );
                                }
                                clients_were_attached = attached;
                            }
                            if account_rename_flush_task
                                .0
                                .as_ref()
                                .is_none_or(|task| task.is_finished())
                                && (router
                                    .runtime_state()
                                    .provider_account_profile_registry()
                                    .pending_account_renames()
                                    .is_ok_and(|pending| !pending.is_empty())
                                    || router
                                        .runtime_state()
                                        .provider_account_profile_registry()
                                        .pending_claude_mode_updates()
                                        .is_ok_and(|pending| !pending.is_empty()))
                            {
                                let state = router.runtime_state().clone();
                                account_rename_flush_task.0 = Some(tokio::spawn(async move {
                                    state.flush_pending_account_renames().await;
                                    state.flush_pending_account_claude_modes().await;
                                }));
                            }
                            // The first tick follows the connect at once, then every sixth.
                            let reauthenticated_heartbeat = heartbeat_registration.is_some();
                            let heartbeat_frame = (reauthenticated_heartbeat
                                || heartbeat_tick % RELAY_BARE_HEARTBEAT_TICKS == 1)
                            .then(|| RelayEnvelope::DaemonHeartbeat {
                                daemon_id: daemon_id.clone(),
                                registration: heartbeat_registration,
                            });
                            if heartbeat_frame.is_some_and(|frame| {
                                send_outgoing_envelope(&outgoing_tx, frame).is_err()
                            }) {
                                abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                                abort_inventory_refresh_task(&mut inventory_refresh_task);
                                payload_tasks.shutdown().await;
                                abort_subscription_tasks(&router, &subscription_tasks).await;
                                writer_task.abort();
                                disconnect_relay_transient(&state, "relay heartbeat send failed", presence).await;
                                break Ok("relay heartbeat send failed");
                            }
                            if reauthenticated_heartbeat {
                                peer_direct.notify_relay_identity_refreshed();
                            }
                            // Same-identity token installation reauthenticates in place.
                            // Its pending confirmation must run after this heartbeat too,
                            // without waiting for a socket reconnect or duplicating retries.
                            // A token installed after this tick's snapshot waits for the
                            // next heartbeat, which carries it; confirm only on a socket
                            // authenticated with the token the owner is told to verify.
                            if static_relay.is_none()
                                && socket_has_current_token(
                                    router.relay_config_snapshot().relay_token.as_deref(),
                                    &active_relay_token,
                                )
                            {
                                slice_activation.resume_pending(
                                    &router,
                                    &state,
                                    &slice_activation_signal,
                                );
                            }
                            if should_start_leased_projection_pump(
                                leased_projection_pump_task.as_ref(),
                            ) {
                                leased_projection_pump_task = Some(spawn_leased_projection_pump(
                                    Arc::clone(&router),
                                    Arc::clone(&state),
                                    outgoing_tx.clone(),
                                ));
                            }
                            if let Some(presence) = presence {
                                if cloud_presence_due {
                                    presence.publish(true, "relay heartbeat");
                                }
                            }
                        }
                    }
                };
                let reconnect_reason = match reconnect_reason {
                    Ok(reason) => reason,
                    Err(error) => {
                        let reason = format!("relay payload handling failed: {error}");
                        if relay_refused_token(&reason) {
                            refused =
                                Some(RefusedCredentials::new(&relay_url, &active_relay_token));
                        }
                        abort_leased_projection_pump_task(&mut leased_projection_pump_task);
                        abort_inventory_refresh_task(&mut inventory_refresh_task);
                        payload_tasks.shutdown().await;
                        abort_subscription_tasks(&router, &subscription_tasks).await;
                        writer_task.abort();
                        disconnect_relay_transient(&state, &reason, presence).await;
                        "relay payload handling failed"
                    }
                };
                // The reader hands over the relay's closing reason before its exit closes
                // the writer, so a heartbeat or the writer's end can stop this connection
                // first. A refusal the reader already holds still counts.
                if refused.is_none() && reader_end_refused_token(&mut reader_end) {
                    refused = Some(RefusedCredentials::new(&relay_url, &active_relay_token));
                }
                let cancelled_reads = reconnect_gate.cancel_reads();
                if cancelled_reads > 0 {
                    crate::logging::info_with_fields(
                        "daemon.relay_client",
                        "reads of clients that left with the relay connection cancelled",
                        serde_json::json!({ "reads": cancelled_reads, "reason": reconnect_reason }),
                    );
                }
                // The connection ended: the live list gives way to the remembered one at once,
                // not after the reconnect delay.
                if owns_remote_inventory(&router, &static_relay) {
                    retain_remembered_remote_machines(&router);
                }
                // A move to another network is not a flaky link: reconnect at once on the new path.
                let delay = if reconnect_reason == NETWORK_PATH_CHANGED {
                    reconnect_attempt = 0;
                    drop_backoff = DropBackoff::default();
                    Duration::ZERO
                } else {
                    drop_backoff.after_connection(connected_at.elapsed());
                    relay_reconnect_delay(&daemon_id, reconnect_attempt)
                        .max(drop_backoff.delay(&daemon_id))
                };
                record_relay_reconnect(&router, &relay_url, reconnect_reason, delay);
                reconnect_attempt = reconnect_attempt.saturating_add(1);
                if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay).await {
                    break 'connector;
                }
            }
            Some(Err(error)) => {
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "relay socket connect failed",
                    serde_json::json!({
                        "relay_url": relay_url,
                        "connect_ms": connect_started.elapsed().as_millis(),
                        "error": error.to_string(),
                    }),
                );
                disconnect_relay_transient(&state, "relay socket connect failed", presence).await;
                let daemon_id = router.relay_daemon_id();
                let delay = relay_reconnect_delay(&daemon_id, reconnect_attempt);
                record_relay_reconnect(&router, &relay_url, "relay socket connect failed", delay);
                reconnect_attempt = reconnect_attempt.saturating_add(1);
                if wait_for_reconnect_delay(shutdown, &mut path, &mut settings, delay).await {
                    break 'connector;
                }
            }
        }
    }
    local_browser.wait_stopped().await;
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod refused_token_tests;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;
