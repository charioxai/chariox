// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-to-kernel direct transport over WebRTC DataChannels.
//!
//! Home <-> worker leased agents, cross-kernel Files copies, and Room shared
//! display RPCs use a mutually authenticated DTLS/SCTP DataChannel. Private
//! pairings authorize the direct exchange. Relay signalled connections are
//! instead bound to short relay leases and checked against relay speed.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use chariox_relay::protocol::{
    ClientTarget, EncryptedRelayPayload, RelayCallerIdentity, RelayError,
};
use chariox_relay::stun;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use str0m::change::SdpOffer;
use str0m::channel::ChannelId;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch, RwLock};
use tokio::time::timeout;

use crate::config::DaemonConfig;
use crate::runtime::router::CommandRouter;
use crate::transport::relay_crypto;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

use super::daemon_requests::request_limits::MAX_MESSAGE_BYTES;
use super::daemon_requests::RelayRequestOutcome;
use super::direct_signal::{self, Pairing};
use super::local_browser::rtc::{crypto_provider, host_addresses};
use super::peer_client::RelayPeerResponseEnvelope;
use super::request_errors::relay_error;
use super::rtc_dial::{self, RtcDialOptions, RtcDialSender};
use super::turn_client::TurnClient;
use super::RelayClientState;

#[derive(Clone)]
pub(super) enum Admission {
    Relay(Option<RelayCallerIdentity>),
    Paired(Pairing),
}

impl Admission {
    fn valid(&self, id: &str, key: &str) -> bool {
        match self {
            Self::Relay(_) => true,
            Self::Paired(pairing) => Pairing::current(id, key).as_ref() == Some(pairing),
        }
    }
}

const PEER_DIRECT_GRANT_TTL_MS: u64 = 30_000;
const PEER_DIRECT_RENEW_INTERVAL: Duration = Duration::from_secs(10);
const PEER_DIRECT_COOLDOWN: Duration = Duration::from_secs(30);
const PEER_DIRECT_SPEED_COOLDOWN: Duration = Duration::from_secs(15);
const PEER_DIRECT_PROMOTE_TOLERANCE_MS: f64 = 15.0;
const PEER_DIRECT_DEMOTE_RATIO: f64 = 1.25;
const PEER_DIRECT_DEMOTE_MARGIN_MS: f64 = 15.0;
const PEER_DIRECT_SEVERE_RATIO: f64 = 2.0;
const PEER_DIRECT_SEVERE_MARGIN_MS: f64 = 50.0;
const MAX_OUTSTANDING_PEER_GRANTS: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const OPEN_TIMEOUT: Duration = Duration::from_secs(6);
const FRAME_LAST: u8 = 0;
const FRAME_MORE: u8 = 1;
const FRAME_PING: u8 = 2;
const FRAME_PONG: u8 = 3;
const FRAGMENT_BYTES: usize = 16 * 1024;
const MAX_DATAGRAM: usize = 2048;
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);
const SILENCE_LIMIT: Duration = Duration::from_secs(3);
const SEND_BUFFER_HIGH: usize = 256 * 1024;
const STUN_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PeerDirectWireFrame {
    PeerChallenge {
        kernel_id: String,
        endpoint_epoch: String,
        challenge: String,
    },
    PeerConnect {
        proof: EncryptedRelayPayload,
    },
    PeerConnected {
        daemon_public_key: String,
        proof: EncryptedRelayPayload,
    },
    PeerRequest {
        request_id: String,
        encrypted_request: EncryptedRelayPayload,
    },
    PeerResponse {
        request_id: String,
        encrypted_response: Option<EncryptedRelayPayload>,
        error: Option<RelayError>,
    },
    PeerEvent {
        encrypted_event: EncryptedRelayPayload,
    },
    Close {
        reason: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct PeerConnectProof {
    grant: String,
    challenge: String,
    kernel_id: String,
    endpoint_epoch: String,
    peer_daemon_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct PeerConnectedProof {
    worker: Option<chariox_relay::protocol::RelayKernelPresence>,
    grant: String,
    challenge: String,
}

#[derive(Clone)]
struct PendingPeerGrant {
    grant_id: String,
    peer_daemon_id: String,
    peer_public_key: String,
    admission: Admission,
    endpoint_epoch: String,
    expires_at_ms: u64,
}

struct ActivePeerLease {
    peer_daemon_id: String,
    peer_public_key: String,
    caller_identity: Option<RelayCallerIdentity>,
    next_sequence: u64,
    expires_at_ms: u64,
}

struct PeerDirectLink {
    worker: Option<chariox_relay::protocol::RelayKernelPresence>,
    peer_public_key: String,
    sender: RtcDialSender,
    in_flight_requests: Arc<Mutex<Vec<String>>>,
}

pub(super) const PEER_DEDUP_TTL: Duration = Duration::from_secs(300);
pub(super) const PEER_DIRECT_REPLAY_WINDOW: Duration = Duration::from_secs(240);
const PEER_DEDUP_MAX_ENTRIES: usize = 2048;

#[allow(clippy::large_enum_variant)]
enum PeerDedupEntry {
    InFlight(watch::Receiver<Option<RelayRequestOutcome>>),
    Completed {
        outcome: RelayRequestOutcome,
        expires_at: Instant,
    },
}

pub(super) fn peer_request_dedup_key(
    stable_sender_id: &str,
    encrypted_request: &EncryptedRelayPayload,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(stable_sender_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(encrypted_request.sender_public_key.as_bytes());
    hasher.update(b"\0");
    hasher.update(encrypted_request.nonce.as_bytes());
    hasher.update(b"\0");
    hasher.update(encrypted_request.ciphertext.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[derive(Default)]
struct PeerDirectInner {
    grants: BTreeMap<String, PendingPeerGrant>,
    leases: BTreeMap<String, ActivePeerLease>,
    links: HashMap<String, PeerDirectLink>,
    dialing: HashMap<String, Instant>,
    cooldowns: HashMap<String, Instant>,
    request_dedup: HashMap<String, PeerDedupEntry>,
}

/// Manages authenticated, speed-checked WebRTC direct channels between kernels.
pub(crate) struct PeerDirectManager {
    inner: Mutex<PeerDirectInner>,
    relay_identity_epoch: watch::Sender<u64>,
    dial_changed: watch::Sender<()>,
}

impl Default for PeerDirectManager {
    fn default() -> Self {
        let (relay_identity_epoch, _) = watch::channel(0);
        Self {
            inner: Mutex::new(PeerDirectInner::default()),
            relay_identity_epoch,
            dial_changed: watch::channel(()).0,
        }
    }
}

pub(crate) fn is_expired_relay_identity_error(error: &RelayError) -> bool {
    error.code == "unauthorized"
        && error
            .message
            .to_ascii_lowercase()
            .contains("identity has expired")
}

struct DedupInFlightGuard<'a> {
    manager: &'a PeerDirectManager,
    key: String,
    finished: bool,
}

impl Drop for DedupInFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            if let Ok(mut guard) = self.manager.inner.lock() {
                if matches!(
                    guard.request_dedup.get(&self.key),
                    Some(PeerDedupEntry::InFlight(_))
                ) {
                    guard.request_dedup.remove(&self.key);
                }
            }
        }
    }
}

impl PeerDirectManager {
    /// Executes an authorized peer operation at most once per unique encrypted
    /// request key so mid-flight direct->relay fallback replays never double-execute
    /// mutations.
    ///
    /// - `check_auth` runs BEFORE every lookup AND again before returning a
    ///   coalesced in-flight result so revoked/expired resource access never
    ///   receives a cached or coalesced response.
    /// - Unexpired replay records are never evicted before `PEER_DEDUP_TTL`;
    ///   if capacity is exhausted, retryable backpressure is returned before
    ///   executing the operation so no mutation runs without a reserved record.
    pub(super) async fn dedup_run_checked<A, AFut, F, Fut>(
        &self,
        key: String,
        check_auth: A,
        f: F,
    ) -> RelayRequestOutcome
    where
        A: Fn() -> AFut,
        AFut: std::future::Future<Output = Result<(), RelayRequestOutcome>>,
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = RelayRequestOutcome>,
    {
        self.dedup_run_checked_with_limit(key, PEER_DEDUP_MAX_ENTRIES, check_auth, f)
            .await
    }

    async fn dedup_run_checked_with_limit<A, AFut, F, Fut>(
        &self,
        key: String,
        max_entries: usize,
        check_auth: A,
        f: F,
    ) -> RelayRequestOutcome
    where
        A: Fn() -> AFut,
        AFut: std::future::Future<Output = Result<(), RelayRequestOutcome>>,
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = RelayRequestOutcome>,
    {
        loop {
            if let Err(denied) = check_auth().await {
                return denied;
            }
            #[allow(clippy::large_enum_variant)]
            enum Action {
                Cached(RelayRequestOutcome),
                Wait(watch::Receiver<Option<RelayRequestOutcome>>),
                Backpressure,
                Run(watch::Sender<Option<RelayRequestOutcome>>),
            }
            let action = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                guard.request_dedup.retain(|_, entry| match entry {
                    PeerDedupEntry::InFlight(_) => true,
                    PeerDedupEntry::Completed { expires_at, .. } => *expires_at > now,
                });
                match guard.request_dedup.get(&key) {
                    Some(PeerDedupEntry::Completed { outcome, .. }) => {
                        Action::Cached(outcome.clone())
                    }
                    Some(PeerDedupEntry::InFlight(rx)) => Action::Wait(rx.clone()),
                    None => {
                        if guard.request_dedup.len() >= max_entries {
                            Action::Backpressure
                        } else {
                            let (tx, rx) = watch::channel(None);
                            guard
                                .request_dedup
                                .insert(key.clone(), PeerDedupEntry::InFlight(rx));
                            Action::Run(tx)
                        }
                    }
                }
            };
            match action {
                Action::Cached(outcome) => return outcome,
                Action::Backpressure => {
                    return RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "peer_dedup_capacity_exhausted",
                            "peer replay window is at capacity; retry shortly",
                            true,
                        )),
                    };
                }
                Action::Wait(mut rx) => {
                    let already = rx.borrow().clone();
                    let waited = if let Some(outcome) = already {
                        Some(outcome)
                    } else if rx.changed().await.is_ok() {
                        rx.borrow().clone()
                    } else {
                        None
                    };
                    if let Some(outcome) = waited {
                        // Revalidate caller/resource authorization after waiting in case
                        // access ended while the original request was in flight.
                        if let Err(denied) = check_auth().await {
                            return denied;
                        }
                        return outcome;
                    }
                    // Original executor cancelled without completing; loop to re-check/execute.
                    continue;
                }
                Action::Run(tx) => {
                    let mut cleanup = DedupInFlightGuard {
                        manager: self,
                        key: key.clone(),
                        finished: false,
                    };
                    let outcome = f().await;
                    {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.request_dedup.insert(
                            key,
                            PeerDedupEntry::Completed {
                                outcome: outcome.clone(),
                                expires_at: Instant::now() + PEER_DEDUP_TTL,
                            },
                        );
                    }
                    cleanup.finished = true;
                    let _ = tx.send(Some(outcome.clone()));
                    return outcome;
                }
            }
        }
    }
}

impl std::fmt::Debug for PeerDirectManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.inner.lock().map(|g| g.links.len()).unwrap_or(0);
        f.debug_struct("PeerDirectManager")
            .field("active_links", &count)
            .finish()
    }
}

impl PeerDirectManager {
    pub(crate) fn has_active_link(&self, peer_daemon_id: &str) -> bool {
        self.inner
            .lock()
            .map(|g| g.links.contains_key(peer_daemon_id))
            .unwrap_or(false)
    }

    /// Wakes every active direct lease renewal loop after the local kernel
    /// reauthenticates or reconnects its relay socket with a fresh token so
    /// responders update their cached caller identity immediately.
    pub(crate) fn notify_relay_identity_refreshed(&self) {
        self.relay_identity_epoch
            .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
    }

    pub(crate) fn subscribe_relay_identity_refresh(&self) -> watch::Receiver<u64> {
        self.relay_identity_epoch.subscribe()
    }

    /// Drops and closes a direct link whose remote lease rejected our request
    /// with an expired relay identity, forcing immediate fallback to the
    /// authenticated relay path with a short cooldown before re-dialing.
    pub(crate) fn invalidate_stale_identity_link(&self, peer_daemon_id: &str) {
        let old = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.cooldowns.insert(
                peer_daemon_id.to_string(),
                Instant::now() + PEER_DIRECT_SPEED_COOLDOWN,
            );
            guard.links.remove(peer_daemon_id)
        };
        if let Some(link) = old {
            link.sender.close();
        }
    }

    #[cfg(test)]
    pub(super) fn test_install_link(
        &self,
        peer_daemon_id: &str,
        peer_public_key: &str,
        sender: RtcDialSender,
    ) {
        self.install_link(
            peer_daemon_id,
            PeerDirectLink {
                peer_public_key: peer_public_key.to_string(),
                worker: None,
                sender,
                in_flight_requests: Arc::new(Mutex::new(Vec::new())),
            },
        );
    }

    /// Tries to send an outbound `DaemonPeerRequest` directly over an active
    /// K2K WebRTC channel. Returns `true` if sent directly, `false` to use relay.
    pub(crate) fn try_send_peer_request(
        &self,
        peer_daemon_id: &str,
        expected_public_key: &str,
        request_id: &str,
        encrypted_request: &EncryptedRelayPayload,
    ) -> bool {
        let (sender, in_flight) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(link) = guard.links.get(peer_daemon_id) else {
                return false;
            };
            if link.peer_public_key != expected_public_key {
                return false;
            }
            (link.sender.clone(), Arc::clone(&link.in_flight_requests))
        };
        let frame = PeerDirectWireFrame::PeerRequest {
            request_id: request_id.to_string(),
            encrypted_request: encrypted_request.clone(),
        };
        let Ok(text) = serde_json::to_string(&frame) else {
            return false;
        };
        if let Ok(mut list) = in_flight.lock() {
            list.push(request_id.to_string());
        }
        if sender.try_send_text(text).is_ok() {
            true
        } else {
            if let Ok(mut list) = in_flight.lock() {
                list.retain(|id| id != request_id);
            }
            self.remove_link(peer_daemon_id);
            false
        }
    }

    /// Tries to send an outbound `DaemonPeerEvent` directly over an active
    /// K2K WebRTC channel. Returns `true` if sent directly, `false` to use relay.
    pub(crate) fn try_send_peer_event(
        &self,
        peer_daemon_id: &str,
        expected_public_key: &str,
        encrypted_event: &EncryptedRelayPayload,
    ) -> bool {
        let sender = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(link) = guard.links.get(peer_daemon_id) else {
                return false;
            };
            if link.peer_public_key != expected_public_key {
                return false;
            }
            link.sender.clone()
        };
        let frame = PeerDirectWireFrame::PeerEvent {
            encrypted_event: encrypted_event.clone(),
        };
        let Ok(text) = serde_json::to_string(&frame) else {
            return false;
        };
        if sender.try_send_text(text).is_ok() {
            true
        } else {
            self.remove_link(peer_daemon_id);
            false
        }
    }

    /// Schedules a non-blocking background direct K2K WebRTC setup for `peer_daemon_id`.
    pub(crate) fn ensure_direct_channel_background(
        self: &Arc<Self>,
        router: Option<Arc<CommandRouter>>,
        config: DaemonConfig,
        state: Arc<RwLock<RelayClientState>>,
        peer_daemon_id: String,
        peer_public_key: String,
    ) {
        if std::env::var("CHARIOX_KERNEL_DIRECT_UDP_PORT")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("off"))
        {
            return;
        }
        let now = Instant::now();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.links.contains_key(&peer_daemon_id) {
                return;
            }
            if guard
                .cooldowns
                .get(&peer_daemon_id)
                .is_some_and(|until| *until > now)
            {
                return;
            }
            if guard
                .dialing
                .get(&peer_daemon_id)
                .is_some_and(|started| started.elapsed() < Duration::from_secs(15))
            {
                return;
            }
            guard.dialing.insert(peer_daemon_id.clone(), now);
        }
        let manager = Arc::clone(self);
        let router = router.map(|r| Arc::downgrade(&r));
        tokio::spawn(async move {
            manager
                .dial_peer_direct(router, config, state, peer_daemon_id, peer_public_key)
                .await;
        });
    }

    pub(super) fn paired_worker(
        &self,
        id: &str,
    ) -> Option<chariox_relay::protocol::RelayKernelPresence> {
        self.inner.lock().ok()?.links.get(id)?.worker.clone()
    }

    pub(super) async fn start_paired_link(
        self: &Arc<Self>,
        config: &DaemonConfig,
        state: &Arc<RwLock<RelayClientState>>,
        id: &str,
        key: &str,
    ) {
        if self.has_active_link(id) {
            return;
        }
        let Some(addr) = direct_signal::address(id) else {
            return;
        };
        let mut changed = self.dial_changed.subscribe();
        let (router, relay) = {
            let guard = state.read().await;
            (
                guard.router_weak.as_ref().and_then(|r| r.upgrade()),
                guard.outgoing_tx.is_some(),
            )
        };
        self.ensure_direct_channel_background(
            router,
            config.clone(),
            Arc::clone(state),
            id.into(),
            key.into(),
        );
        let budget = if !relay {
            Duration::from_secs(10)
        } else if matches!(addr.ip(), IpAddr::V4(ip) if ip.is_private() || ip.is_loopback())
            || matches!(addr.ip(), IpAddr::V6(ip) if ip.is_unique_local() || ip.is_loopback())
        {
            Duration::from_millis(400)
        } else {
            Duration::from_millis(800)
        };
        let _ = timeout(budget, async {
            while self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .dialing
                .contains_key(id)
            {
                if changed.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
    }

    async fn dial_peer_direct(
        self: Arc<Self>,
        router: Option<std::sync::Weak<CommandRouter>>,
        config: DaemonConfig,
        state: Arc<RwLock<RelayClientState>>,
        peer_daemon_id: String,
        peer_public_key: String,
    ) {
        let result = self
            .dial_peer_direct_inner(router, &config, &state, &peer_daemon_id, &peer_public_key)
            .await;
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.dialing.remove(&peer_daemon_id);
        }
        self.dial_changed.send_replace(());
        if let Err((reason, cooldown)) = result {
            self.set_cooldown(&peer_daemon_id, cooldown);
            crate::logging::debug_with_fields(
                "daemon.peer_direct",
                "k2k direct channel stayed on relay",
                serde_json::json!({
                    "peer_daemon_id": peer_daemon_id,
                    "reason": reason,
                }),
            );
        }
    }

    async fn dial_peer_direct_inner(
        self: &Arc<Self>,
        router: Option<std::sync::Weak<CommandRouter>>,
        config: &DaemonConfig,
        state: &Arc<RwLock<RelayClientState>>,
        peer_daemon_id: &str,
        peer_public_key: &str,
    ) -> Result<(), (String, Duration)> {
        let paired = direct_signal::address(peer_daemon_id).and_then(|addr| {
            Pairing::current(peer_daemon_id, peer_public_key).map(|pairing| (addr, pairing))
        });
        let (stun_servers, ice_servers, relay_url) = if paired.is_some() {
            (vec![], vec![], None)
        } else {
            let stun = resolve_relay_stun(config).await;
            let guard = state.read().await;
            (
                stun,
                guard.ice_servers.clone(),
                guard.connected_relay_url.clone(),
            )
        };
        let pending = rtc_dial::create_offer(RtcDialOptions {
            stun_servers,
            ice_servers,
            relay_url,
            connect_timeout: OPEN_TIMEOUT,
            ..RtcDialOptions::default()
        })
        .await
        .map_err(|e| (e, PEER_DIRECT_COOLDOWN))?;

        let target = ClientTarget {
            daemon_id: Some(peer_daemon_id.to_string()),
            daemon_alias: None,
        };
        let rpc_start = Instant::now();
        let response = if let Some((addr, _)) = &paired {
            direct_signal::exchange(
                *addr,
                config,
                peer_daemon_id,
                peer_public_key,
                pending.offer_sdp(),
            )
            .await
            .ok_or_else(|| ("direct signalling failed".into(), PEER_DIRECT_COOLDOWN))?
        } else {
            super::peer_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                config,
                state,
                target.clone(),
                peer_public_key,
                RelayPeerRequest::PeerDirectConnect {
                    offer: pending.offer_sdp().to_string(),
                },
                Duration::from_secs(8),
            )
            .await
            .map_err(|e| (e.to_string(), PEER_DIRECT_COOLDOWN))?
        };
        let connect_relay_rtt_ms = rpc_start.elapsed().as_secs_f64() * 1000.0;

        let RelayPeerResponse::PeerDirectConnectIssued {
            answer,
            grant,
            kernel_id,
            endpoint_epoch,
            ..
        } = response
        else {
            return Err((
                "peer did not return PeerDirectConnectIssued".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        };
        if kernel_id != peer_daemon_id {
            return Err((
                "peer direct grant named a different kernel".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        }

        let mut handle = pending
            .connect(&answer)
            .await
            .map_err(|e| (e, PEER_DIRECT_COOLDOWN))?;

        // Mutual kernel-key proof handshake
        let challenge_raw = timeout(HANDSHAKE_TIMEOUT, handle.incoming_rx.recv())
            .await
            .map_err(|_| {
                (
                    "peer direct handshake timed out".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?
            .ok_or_else(|| {
                (
                    "peer direct channel closed before challenge".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?;
        let challenge_frame: PeerDirectWireFrame =
            serde_json::from_str(&challenge_raw).map_err(|_| {
                (
                    "invalid peer challenge frame".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?;
        let PeerDirectWireFrame::PeerChallenge {
            kernel_id: ch_kernel_id,
            endpoint_epoch: ch_epoch,
            challenge,
        } = challenge_frame
        else {
            return Err((
                "expected peer_challenge frame".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        };
        if ch_kernel_id != peer_daemon_id || ch_epoch != endpoint_epoch {
            return Err((
                "peer challenge identity mismatch".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        }

        let self_daemon_id = config.daemon_id.clone();
        let proof_payload = serde_json::to_vec(&PeerConnectProof {
            grant: grant.clone(),
            challenge: challenge.clone(),
            kernel_id: peer_daemon_id.to_string(),
            endpoint_epoch: endpoint_epoch.clone(),
            peer_daemon_id: self_daemon_id,
        })
        .map_err(|e| (e.to_string(), PEER_DIRECT_COOLDOWN))?;
        let encrypted_proof = relay_crypto::encrypt_payload_for_peer(
            &config.relay_private_key,
            peer_public_key,
            &proof_payload,
        )
        .map_err(|e| (e.to_string(), PEER_DIRECT_COOLDOWN))?;
        let connect_json = serde_json::to_string(&PeerDirectWireFrame::PeerConnect {
            proof: encrypted_proof,
        })
        .map_err(|e| (e.to_string(), PEER_DIRECT_COOLDOWN))?;
        handle
            .send_text(connect_json)
            .await
            .map_err(|e| (e, PEER_DIRECT_COOLDOWN))?;

        let connected_raw = timeout(HANDSHAKE_TIMEOUT, handle.incoming_rx.recv())
            .await
            .map_err(|_| {
                (
                    "peer direct connected timeout".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?
            .ok_or_else(|| {
                (
                    "peer direct channel closed before connected".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?;
        let connected_frame: PeerDirectWireFrame =
            serde_json::from_str(&connected_raw).map_err(|_| {
                (
                    "invalid peer_connected frame".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?;
        let PeerDirectWireFrame::PeerConnected {
            daemon_public_key,
            proof,
        } = connected_frame
        else {
            return Err((
                "expected peer_connected frame".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        };
        if daemon_public_key != peer_public_key || proof.sender_public_key != peer_public_key {
            return Err((
                "peer_connected key mismatch".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        }
        let decrypted =
            relay_crypto::decrypt_payload_for_private_key(&config.relay_private_key, &proof)
                .map_err(|e| (e.to_string(), PEER_DIRECT_COOLDOWN))?;
        let confirmed: PeerConnectedProof =
            serde_json::from_slice(&decrypted.plaintext).map_err(|_| {
                (
                    "invalid peer_connected proof".to_string(),
                    PEER_DIRECT_COOLDOWN,
                )
            })?;
        if confirmed.grant != grant || confirmed.challenge != challenge {
            return Err((
                "peer_connected proof mismatch".to_string(),
                PEER_DIRECT_COOLDOWN,
            ));
        }

        let (direct_rtt_ms, relay_rtt_ms) = if let Some((_, pairing)) = &paired {
            if Pairing::current(peer_daemon_id, peer_public_key).as_ref() != Some(pairing)
                || !confirmed.worker.as_ref().is_some_and(|worker| {
                    worker.machine_id == pairing.machine
                        && worker.public_key == peer_public_key
                        && worker.kernel_id == peer_daemon_id
                })
            {
                handle.close();
                return Err(("machine pairing changed".into(), PEER_DIRECT_COOLDOWN));
            }
            (None, None)
        } else {
            // Brief settle window so ICE can finish promoting srflx over relayed when both exist.
            tokio::time::sleep(Duration::from_millis(200)).await;
            // Speed-based path selection: adopt direct ONLY if at least as fast as relay!
            let direct_rtt_ms = handle.measure_rtt_ms(3).await;
            // Measure clean 1-RTT relay speed with PeerDirectRenew(sequence=1) so STUN setup never skews relay RTT.
            let renew_start = Instant::now();
            let first_renew =
                super::peer_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                    config,
                    state,
                    target.clone(),
                    peer_public_key,
                    RelayPeerRequest::PeerDirectRenew {
                        grant: grant.clone(),
                        sequence: 1,
                    },
                    Duration::from_secs(5),
                )
                .await;
            let relay_rtt_ms = match first_renew {
                Ok(RelayPeerResponse::PeerDirectLeaseRenewed { .. }) => {
                    renew_start.elapsed().as_secs_f64() * 1000.0
                }
                _ => connect_relay_rtt_ms,
            };
            if let Some(direct_ms) = direct_rtt_ms {
                if direct_ms > relay_rtt_ms + PEER_DIRECT_PROMOTE_TOLERANCE_MS {
                    handle.close();
                    return Err((
                        format!(
                            "direct RTT {direct_ms:.1}ms slower than relay {relay_rtt_ms:.1}ms"
                        ),
                        PEER_DIRECT_SPEED_COOLDOWN,
                    ));
                }
            }

            (direct_rtt_ms, Some(relay_rtt_ms))
        };
        let sender = handle.clone_sender();
        let in_flight = Arc::new(Mutex::new(Vec::new()));
        self.install_link(
            peer_daemon_id,
            PeerDirectLink {
                peer_public_key: peer_public_key.to_string(),
                worker: paired.as_ref().and(confirmed.worker),
                sender: sender.clone(),
                in_flight_requests: Arc::clone(&in_flight),
            },
        );
        crate::logging::info_with_fields(
            "daemon.peer_direct",
            "k2k direct channel connected",
            serde_json::json!({
                "peer_daemon_id": peer_daemon_id,
                "direct_rtt_ms": direct_rtt_ms,
                "relay_rtt_ms": relay_rtt_ms,
            }),
        );

        // Spawn reader loop + relay lease renewal & mid-session speed monitor
        let manager_for_read = Arc::clone(self);
        let peer_id_read = peer_daemon_id.to_string();
        let state_read = Arc::clone(state);
        let in_flight_read = Arc::clone(&in_flight);
        let sender_read = sender.clone();
        let router_read = router.clone();
        tokio::spawn(async move {
            run_peer_direct_reader(
                manager_for_read,
                router_read,
                state_read,
                peer_id_read,
                None,
                sender_read,
                handle.incoming_rx,
                in_flight_read,
            )
            .await;
        });

        if let Some((_, pairing)) = paired {
            let id = peer_daemon_id.to_owned();
            let key = peer_public_key.to_owned();
            let owner = Arc::downgrade(&in_flight);
            tokio::spawn(async move {
                while owner.strong_count() > 0 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if Pairing::current(&id, &key).as_ref() != Some(&pairing) {
                        sender.close();
                        break;
                    }
                }
            });
            return Ok(());
        }
        let manager_for_renew = Arc::clone(self);
        let mut identity_refresh_rx = self.subscribe_relay_identity_refresh();
        let config_renew = config.clone();
        let state_renew = Arc::clone(state);
        let peer_id_renew = peer_daemon_id.to_string();
        let peer_pk_renew = peer_public_key.to_string();
        let in_flight_renew = Arc::clone(&in_flight);
        tokio::spawn(async move {
            let mut next_sequence = 2u64;
            let mut consecutive_slow = 0u32;
            loop {
                let periodic_tick = tokio::select! {
                    _ = tokio::time::sleep(PEER_DIRECT_RENEW_INTERVAL) => true,
                    changed = identity_refresh_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        false
                    }
                };
                if !manager_for_renew.has_active_link(&peer_id_renew) {
                    break;
                }
                let seq = next_sequence;
                next_sequence += 1;
                let t0 = Instant::now();
                let renewed =
                    super::peer_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                        &config_renew,
                        &state_renew,
                        target.clone(),
                        &peer_pk_renew,
                        RelayPeerRequest::PeerDirectRenew {
                            grant: grant.clone(),
                            sequence: seq,
                        },
                        Duration::from_secs(5),
                    )
                    .await;
                let relay_rtt_ms = t0.elapsed().as_secs_f64() * 1000.0;
                match renewed {
                    Ok(RelayPeerResponse::PeerDirectLeaseRenewed {
                        next_sequence: ack_seq,
                        ..
                    }) if ack_seq == seq + 1 => {
                        // Skip speed-demotion probes on immediate identity-refresh wakes
                        // and while bulk requests are saturating the channel so neither
                        // triggers a false path demotion.
                        if !periodic_tick {
                            continue;
                        }
                        let is_idle = in_flight_renew
                            .lock()
                            .map(|list| list.is_empty())
                            .unwrap_or(true);
                        if !is_idle {
                            consecutive_slow = 0;
                            continue;
                        }
                        if let Some(direct_rtt_ms) = sender.ping_rtt_ms().await {
                            if direct_rtt_ms
                                > relay_rtt_ms * PEER_DIRECT_SEVERE_RATIO
                                    + PEER_DIRECT_SEVERE_MARGIN_MS
                            {
                                consecutive_slow = 2;
                            } else if direct_rtt_ms
                                > relay_rtt_ms * PEER_DIRECT_DEMOTE_RATIO
                                    + PEER_DIRECT_DEMOTE_MARGIN_MS
                            {
                                consecutive_slow += 1;
                            } else {
                                consecutive_slow = 0;
                            }
                            if consecutive_slow >= 2 {
                                manager_for_renew
                                    .set_cooldown(&peer_id_renew, PEER_DIRECT_SPEED_COOLDOWN);
                                manager_for_renew.remove_link(&peer_id_renew);
                                sender.close();
                                break;
                            }
                        }
                    }
                    _ => {
                        manager_for_renew.remove_link(&peer_id_renew);
                        sender.close();
                        break;
                    }
                }
            }
        });
        Ok(())
    }

    /// Only authenticated signalling may allocate an RTC responder.
    pub(super) fn accept_peer_direct_connect<'a>(
        self: &'a Arc<Self>,
        router: Arc<CommandRouter>,
        state: Arc<RwLock<RelayClientState>>,
        from_daemon_id: &'a str,
        requester_public_key: &'a str,
        admission: Admission,
        offer_sdp: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<RelayPeerResponse, RelayError>> + Send + 'a>,
    > {
        Box::pin(async move {
            if offer_sdp.len() > 16 * 1024 {
                return Err(relay_error(
                    "invalid_webrtc_offer",
                    "peer WebRTC offer too large",
                    false,
                ));
            }
            let offer = SdpOffer::from_sdp_string(offer_sdp).map_err(|_| {
                relay_error(
                    "invalid_webrtc_offer",
                    "invalid peer WebRTC offer SDP",
                    false,
                )
            })?;
            let mut interfaces = host_addresses();
            if interfaces.is_empty() {
                interfaces.push(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
            }
            let mut sockets = Vec::new();
            let mut addresses = Vec::new();
            for ip in interfaces {
                if let Ok(socket) = UdpSocket::bind((ip, 0)).await {
                    if let Ok(addr) = socket.local_addr() {
                        sockets.push(Arc::new(socket));
                        addresses.push(addr);
                    }
                }
            }
            if sockets.is_empty() {
                return Err(relay_error(
                    "direct_unavailable",
                    "no UDP socket available for peer direct",
                    true,
                ));
            }
            let config = router.relay_config_snapshot();
            let (stun_servers, ice_servers, relay_url) =
                if matches!(admission, Admission::Paired(_)) {
                    (vec![], vec![], None)
                } else {
                    let stun = resolve_relay_stun(&config).await;
                    let guard = state.read().await;
                    (
                        stun,
                        guard.ice_servers.clone(),
                        guard.connected_relay_url.clone(),
                    )
                };
            let stun_fut = async {
                let mut out = Vec::new();
                if !stun_servers.is_empty() {
                    let lookups =
                        sockets
                            .iter()
                            .zip(addresses.iter())
                            .filter_map(|(sock, base)| {
                                let server = *stun_servers
                                    .iter()
                                    .find(|s| s.is_ipv4() == base.is_ipv4())?;
                                Some(stun_lookup_quick(Arc::clone(sock), *base, server))
                            });
                    for res in futures_util::future::join_all(lookups)
                        .await
                        .into_iter()
                        .flatten()
                    {
                        if res.0 != res.1 {
                            out.push(res);
                        }
                    }
                }
                out
            };
            let turn_fut = async {
                if ice_servers.is_empty() {
                    None
                } else {
                    TurnClient::allocate(
                        &ice_servers,
                        relay_url.as_deref(),
                        Duration::from_millis(600),
                    )
                    .await
                }
            };
            let (reflexive, mut turn) = tokio::join!(stun_fut, turn_fut);
            if let Some(ref mut tc) = turn {
                tc.prime_permissions_from_sdp(offer_sdp).await;
            }
            let mut rtc = RtcConfig::new()
                .set_crypto_provider(crypto_provider())
                .build(Instant::now());
            for addr in &addresses {
                if let Ok(candidate) = Candidate::host(*addr, "udp") {
                    rtc.add_local_candidate(candidate);
                }
            }
            for (mapped, base) in reflexive {
                if let Ok(candidate) = Candidate::server_reflexive(mapped, base, "udp") {
                    rtc.add_local_candidate(candidate);
                }
            }
            if let Some(ref tc) = turn {
                if let Ok(candidate) = Candidate::relayed(tc.relayed_addr(), tc.local_addr(), "udp")
                {
                    rtc.add_local_candidate(candidate);
                }
            }
            let answer = rtc.sdp_api().accept_offer(offer).map_err(|_| {
                relay_error(
                    "invalid_webrtc_offer",
                    "peer offer has no usable data channel",
                    false,
                )
            })?;

            let now_ms = crate::session::unix_epoch_ms();
            let expires_at_ms = now_ms.saturating_add(PEER_DIRECT_GRANT_TTL_MS);
            let grant_id = random_token();
            let endpoint_epoch = random_token();
            let pending_grant = PendingPeerGrant {
                grant_id: grant_id.clone(),
                peer_daemon_id: from_daemon_id.to_string(),
                peer_public_key: requester_public_key.to_string(),
                admission,
                endpoint_epoch: endpoint_epoch.clone(),
                expires_at_ms,
            };
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.grants.retain(|_, g| g.expires_at_ms > now_ms);
                while guard.grants.len() >= MAX_OUTSTANDING_PEER_GRANTS {
                    if let Some(first) = guard.grants.keys().next().cloned() {
                        guard.grants.remove(&first);
                    } else {
                        break;
                    }
                }
                guard.grants.insert(grant_id.clone(), pending_grant.clone());
            }

            let self_kernel_id = router.relay_daemon_id();
            let router_weak = Arc::downgrade(&router);
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                run_peer_direct_responder(
                    manager,
                    router_weak,
                    state,
                    rtc,
                    sockets,
                    turn,
                    pending_grant,
                )
                .await;
            });

            Ok(RelayPeerResponse::PeerDirectConnectIssued {
                answer: answer.to_sdp_string(),
                grant: grant_id,
                kernel_id: self_kernel_id,
                endpoint_epoch,
                expires_at_ms,
                expires_in_ms: PEER_DIRECT_GRANT_TTL_MS,
            })
        })
    }

    /// Responder side: handles `RelayPeerRequest::PeerDirectRenew { grant, sequence }`.
    pub(crate) fn renew_peer_direct_lease(
        &self,
        from_daemon_id: &str,
        requester_public_key: &str,
        grant_id: &str,
        sequence: u64,
        caller_identity: Option<RelayCallerIdentity>,
    ) -> Result<RelayPeerResponse, RelayError> {
        let now_ms = crate::session::unix_epoch_ms();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.leases.retain(|_, l| l.expires_at_ms > now_ms);
        let Some(lease) = guard.leases.get_mut(grant_id) else {
            return Err(relay_error(
                "lease_unknown",
                "peer direct lease not found or expired",
                false,
            ));
        };
        if lease.peer_daemon_id != from_daemon_id
            || lease.peer_public_key != requester_public_key
            || lease.next_sequence != sequence
        {
            return Err(relay_error(
                "lease_refused",
                "peer direct lease renewal refused",
                false,
            ));
        }
        if let Some(identity) = caller_identity.as_ref() {
            let legacy_unbounded = identity.expires_at_ms == 0 && identity.token_id.is_none();
            if !legacy_unbounded && identity.expires_at_ms <= now_ms {
                return Err(relay_error(
                    "unauthorized",
                    "relay caller identity has expired",
                    false,
                ));
            }
        }
        // PeerDirectRenew runs over the relay and carries the peer's freshly
        // reauthenticated caller identity; update the direct lease so requests
        // over a long-lived k2k channel do not fail when the initial token expires.
        lease.caller_identity = caller_identity;
        lease.next_sequence = sequence.saturating_add(1);
        lease.expires_at_ms = now_ms.saturating_add(PEER_DIRECT_GRANT_TTL_MS);
        Ok(RelayPeerResponse::PeerDirectLeaseRenewed {
            next_sequence: lease.next_sequence,
            expires_at_ms: lease.expires_at_ms,
            expires_in_ms: PEER_DIRECT_GRANT_TTL_MS,
        })
    }

    fn install_link(&self, peer_daemon_id: &str, link: PeerDirectLink) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.cooldowns.remove(peer_daemon_id);
        if let Some(old) = guard.links.insert(peer_daemon_id.to_string(), link) {
            old.sender.close();
        }
    }

    fn remove_link(&self, peer_daemon_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.links.remove(peer_daemon_id);
    }

    fn set_cooldown(&self, peer_daemon_id: &str, dur: Duration) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .cooldowns
            .insert(peer_daemon_id.to_string(), Instant::now() + dur);
    }

    fn lease_expired(&self, grant_id: &str) -> bool {
        let now_ms = crate::session::unix_epoch_ms();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .leases
            .get(grant_id)
            .is_none_or(|lease| lease.expires_at_ms <= now_ms)
    }

    pub(crate) fn lease_caller_identity(&self, grant_id: &str) -> Option<RelayCallerIdentity> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .leases
            .get(grant_id)
            .and_then(|lease| lease.caller_identity.clone())
    }
}

async fn run_peer_direct_responder(
    manager: Arc<PeerDirectManager>,
    router: std::sync::Weak<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    mut rtc: Rtc,
    sockets: Vec<Arc<UdpSocket>>,
    mut turn: Option<TurnClient>,
    grant: PendingPeerGrant,
) {
    let (udp_tx, mut udp_rx) = mpsc::channel::<(Vec<u8>, SocketAddr, SocketAddr, bool)>(256);
    let mut readers = Vec::new();
    for sock in &sockets {
        let s = Arc::clone(sock);
        let Ok(dst) = s.local_addr() else { continue };
        let tx = udp_tx.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = vec![0_u8; MAX_DATAGRAM];
            while let Ok((len, src)) = s.recv_from(&mut buf).await {
                if tx
                    .send((buf[..len].to_vec(), src, dst, false))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
    if let Some(ref tc) = turn {
        let s = tc.socket();
        let relayed = tc.relayed_addr();
        let server = tc.server_addr();
        let tx = udp_tx.clone();
        readers.push(tokio::spawn(async move {
            let mut buf = vec![0_u8; MAX_DATAGRAM];
            while let Ok((len, src)) = s.recv_from(&mut buf).await {
                if src == server
                    && tx
                        .send((buf[..len].to_vec(), src, relayed, true))
                        .await
                        .is_err()
                {
                    break;
                }
            }
        }));
    }
    drop(udp_tx);

    let (send_tx, mut send_rx) = mpsc::channel::<String>(128);
    let (recv_tx, mut recv_rx) = mpsc::channel::<String>(256);
    let mut channel_id: Option<ChannelId> = None;
    let mut pending_frames: VecDeque<Vec<u8>> = VecDeque::new();
    let mut reassembly = Vec::new();
    let open_deadline = Instant::now() + OPEN_TIMEOUT;
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_turn_refresh = Instant::now();
    let mut last_buffered = 0usize;
    let (opened_tx, opened_rx) = oneshot::channel::<()>();
    let mut opened_tx = Some(opened_tx);

    // Spawn handshake & reader coordinator once channel opens
    let grant_for_session = grant.clone();
    let manager_session = Arc::clone(&manager);
    let router_session = router.clone();
    let state_session = Arc::clone(&state);
    let send_tx_session = send_tx.clone();
    let session_task = tokio::spawn(async move {
        if timeout(OPEN_TIMEOUT, opened_rx).await.is_err() {
            return;
        }
        let challenge = random_token();
        let Some(self_kernel_id) = router_session.upgrade().map(|r| r.relay_daemon_id()) else {
            return;
        };
        let Ok(challenge_json) = serde_json::to_string(&PeerDirectWireFrame::PeerChallenge {
            kernel_id: self_kernel_id.clone(),
            endpoint_epoch: grant_for_session.endpoint_epoch.clone(),
            challenge: challenge.clone(),
        }) else {
            return;
        };
        if send_tx_session.send(challenge_json).await.is_err() {
            return;
        }
        let Ok(Some(reply_raw)) = timeout(HANDSHAKE_TIMEOUT, recv_rx.recv()).await else {
            return;
        };
        let Ok(PeerDirectWireFrame::PeerConnect { proof }) = serde_json::from_str(&reply_raw)
        else {
            return;
        };
        if proof.sender_public_key != grant_for_session.peer_public_key {
            return;
        }
        let Some(daemon_private_key) = router_session.upgrade().map(|r| r.relay_private_key())
        else {
            return;
        };
        let Ok(decrypted) =
            relay_crypto::decrypt_payload_for_private_key(&daemon_private_key, &proof)
        else {
            return;
        };
        let Ok(parsed): Result<PeerConnectProof, _> = serde_json::from_slice(&decrypted.plaintext)
        else {
            return;
        };
        if parsed.grant != grant_for_session.grant_id
            || parsed.challenge != challenge
            || parsed.kernel_id != self_kernel_id
            || parsed.endpoint_epoch != grant_for_session.endpoint_epoch
            || parsed.peer_daemon_id != grant_for_session.peer_daemon_id
        {
            return;
        }
        if !grant_for_session.admission.valid(
            &grant_for_session.peer_daemon_id,
            &grant_for_session.peer_public_key,
        ) {
            return;
        }
        // Redeem single-use grant into active lease
        let redeemed = {
            let now_ms = crate::session::unix_epoch_ms();
            let mut guard = manager_session
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(g) = guard.grants.remove(&grant_for_session.grant_id) {
                if g.expires_at_ms > now_ms {
                    if let Admission::Relay(identity) = &g.admission {
                        guard.leases.insert(
                            g.grant_id.clone(),
                            ActivePeerLease {
                                peer_daemon_id: g.peer_daemon_id.clone(),
                                peer_public_key: g.peer_public_key.clone(),
                                caller_identity: identity.clone(),
                                next_sequence: 1,
                                expires_at_ms: g.expires_at_ms,
                            },
                        );
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if !redeemed {
            return;
        }
        let worker = if matches!(grant_for_session.admission, Admission::Paired(_)) {
            let Some(router) = router_session.upgrade() else {
                return;
            };
            Some(direct_signal::worker_presence(&router))
        } else {
            None
        };
        let Ok(confirm_bytes) = serde_json::to_vec(&PeerConnectedProof {
            worker,
            grant: grant_for_session.grant_id.clone(),
            challenge,
        }) else {
            return;
        };
        let Ok(confirm_proof) = relay_crypto::encrypt_payload_for_peer(
            &daemon_private_key,
            &grant_for_session.peer_public_key,
            &confirm_bytes,
        ) else {
            return;
        };
        let Some(daemon_public_key) = router_session
            .upgrade()
            .map(|r| r.relay_config_snapshot().relay_public_key)
        else {
            return;
        };
        let Ok(connected_json) = serde_json::to_string(&PeerDirectWireFrame::PeerConnected {
            daemon_public_key,
            proof: confirm_proof,
        }) else {
            return;
        };
        if send_tx_session.send(connected_json).await.is_err() {
            return;
        }

        let mut recheck = tokio::time::interval(Duration::from_secs(1));
        loop {
            let raw = tokio::select! {
                biased;
                _ = recheck.tick() => {
                    if !grant_for_session.admission.valid(&grant_for_session.peer_daemon_id, &grant_for_session.peer_public_key)
                        || (matches!(grant_for_session.admission, Admission::Relay(_)) && manager_session.lease_expired(&grant_for_session.grant_id)) {
                        break;
                    }
                    continue;
                }
                raw = recv_rx.recv() => match raw { Some(raw) => raw, None => break },
            };
            if matches!(grant_for_session.admission, Admission::Relay(_))
                && manager_session.lease_expired(&grant_for_session.grant_id)
            {
                break;
            }
            let Ok(frame) = serde_json::from_str::<PeerDirectWireFrame>(&raw) else {
                break;
            };
            match frame {
                PeerDirectWireFrame::PeerRequest {
                    request_id,
                    encrypted_request,
                } => {
                    if encrypted_request.sender_public_key != grant_for_session.peer_public_key {
                        break;
                    }
                    let Some(router) = router_session.upgrade() else {
                        break;
                    };
                    let state = Arc::clone(&state_session);
                    let from_id = grant_for_session.peer_daemon_id.clone();
                    let identity =
                        manager_session.lease_caller_identity(&grant_for_session.grant_id);
                    let reply_tx = send_tx_session.clone();
                    tokio::spawn(async move {
                        let outcome =
                            Box::pin(super::peer_requests::handle_daemon_peer_request_inner(
                                &router,
                                &state,
                                &from_id,
                                identity,
                                encrypted_request,
                                true,
                            ))
                            .await;
                        let resp_frame = PeerDirectWireFrame::PeerResponse {
                            request_id,
                            encrypted_response: outcome.encrypted_response,
                            error: outcome.error,
                        };
                        if let Ok(text) = serde_json::to_string(&resp_frame) {
                            let _ = reply_tx.send(text).await;
                        }
                    });
                }
                PeerDirectWireFrame::PeerEvent { encrypted_event } => {
                    if encrypted_event.sender_public_key != grant_for_session.peer_public_key {
                        break;
                    }
                    let Some(router) = router_session.upgrade() else {
                        break;
                    };
                    let state = Arc::clone(&state_session);
                    let from_id = grant_for_session.peer_daemon_id.clone();
                    let identity =
                        manager_session.lease_caller_identity(&grant_for_session.grant_id);
                    tokio::spawn(async move {
                        let _ = super::peer_events::handle_daemon_peer_event(
                            &router,
                            &state,
                            &from_id,
                            identity,
                            encrypted_event,
                        )
                        .await;
                    });
                }
                // This half only accepts requests. Responses belong to the
                // dialler that registered the request on its own channel.
                PeerDirectWireFrame::PeerResponse { .. } => break,
                PeerDirectWireFrame::Close { .. } => break,
                _ => {}
            }
        }
        manager_session
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .leases
            .remove(&grant_for_session.grant_id);
    });

    // Drive str0m responder UDP loop
    loop {
        let mut write_blocked = false;
        if let Some(cid) = channel_id {
            if let Some(mut ch) = rtc.channel(cid) {
                while let Some(frame) = pending_frames.front() {
                    let is_pong = frame.first() == Some(&FRAME_PONG);
                    if ch.buffered_amount() >= SEND_BUFFER_HIGH && !is_pong {
                        write_blocked = true;
                        break;
                    }
                    match ch.write(true, frame) {
                        Ok(true) => {
                            pending_frames.pop_front();
                        }
                        Ok(false) => {
                            write_blocked = true;
                            break;
                        }
                        Err(_) => {
                            write_blocked = true;
                            break;
                        }
                    }
                }
                let buffered = ch.buffered_amount();
                if buffered < last_buffered {
                    last_heard = Instant::now();
                }
                last_buffered = buffered;
            }
        }

        let mut next_timeout = None;
        let mut ended = false;
        while let Ok(output) = rtc.poll_output() {
            match output {
                Output::Timeout(t) => {
                    next_timeout = Some(t);
                    break;
                }
                Output::Transmit(transmit) => {
                    if let Some(ref mut tc) = turn {
                        if transmit.source == tc.relayed_addr() {
                            tc.send_to_peer(transmit.destination, &transmit.contents)
                                .await;
                            continue;
                        }
                    }
                    if let Some(sock) = sockets
                        .iter()
                        .find(|s| s.local_addr().is_ok_and(|a| a == transmit.source))
                    {
                        let _ = sock.send_to(&transmit.contents, transmit.destination).await;
                    } else if let Some(sock) = sockets.iter().find(|s| {
                        s.local_addr()
                            .is_ok_and(|a| a.is_ipv4() == transmit.destination.is_ipv4())
                    }) {
                        let _ = sock.send_to(&transmit.contents, transmit.destination).await;
                    }
                }
                Output::Event(event) => match event {
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        ended = true;
                        break;
                    }
                    Event::ChannelOpen(id, _) if channel_id.is_none() => {
                        channel_id = Some(id);
                        last_heard = Instant::now();
                        last_ping = Instant::now();
                        if let Some(mut ch) = rtc.channel(id) {
                            ch.set_buffered_amount_low_threshold(SEND_BUFFER_HIGH / 2);
                        }
                        if let Some(tx) = opened_tx.take() {
                            let _ = tx.send(());
                        }
                    }
                    Event::ChannelData(data) if Some(data.id) == channel_id => {
                        last_heard = Instant::now();
                        let Some((&kind, payload)) =
                            data.data.split_first().filter(|_| data.binary)
                        else {
                            ended = true;
                            break;
                        };
                        match kind {
                            FRAME_PING => pending_frames.push_front(vec![FRAME_PONG]),
                            FRAME_PONG => {}
                            FRAME_MORE | FRAME_LAST => {
                                if reassembly.len() + payload.len() > MAX_MESSAGE_BYTES {
                                    ended = true;
                                    break;
                                }
                                reassembly.extend_from_slice(payload);
                                if kind == FRAME_LAST {
                                    match String::from_utf8(std::mem::take(&mut reassembly)) {
                                        Ok(text) => {
                                            if recv_tx.try_send(text).is_err() {
                                                ended = true;
                                                break;
                                            }
                                        }
                                        Err(_) => {
                                            ended = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            _ => {
                                ended = true;
                                break;
                            }
                        }
                    }
                    Event::ChannelClose(id) if Some(id) == channel_id => {
                        ended = true;
                        break;
                    }
                    _ => {}
                },
            }
        }
        if ended || !rtc.is_alive() || session_task.is_finished() {
            break;
        }
        let now = Instant::now();
        if channel_id.is_none() && now >= open_deadline {
            break;
        }
        if channel_id.is_some() {
            if last_heard.elapsed() >= SILENCE_LIMIT {
                break;
            }
            if last_ping.elapsed() >= KEEPALIVE_INTERVAL {
                pending_frames.push_front(vec![FRAME_PING]);
                last_ping = now;
                continue;
            }
        }
        if let Some(ref mut tc) = turn {
            if last_turn_refresh.elapsed() >= tc.refresh_interval() {
                tc.refresh(600).await;
                last_turn_refresh = now;
            }
        }
        // Flush queued frames (especially FRAME_PONG and bulk chunks) immediately without sleeping.
        if let Some(cid) = channel_id {
            if !write_blocked && !pending_frames.is_empty() {
                if let Some(mut ch) = rtc.channel(cid) {
                    let is_pong =
                        pending_frames.front().and_then(|f| f.first()) == Some(&FRAME_PONG);
                    if is_pong || ch.buffered_amount() < SEND_BUFFER_HIGH {
                        continue;
                    }
                }
            }
        }
        let wake_at = {
            let mut target = next_timeout.unwrap_or_else(|| now + Duration::from_millis(50));
            if channel_id.is_none() {
                target = target.min(open_deadline);
            } else {
                target = target
                    .min(last_ping + KEEPALIVE_INTERVAL)
                    .min(last_heard + SILENCE_LIMIT);
            }
            target
        };
        let sleep_dur = wake_at.saturating_duration_since(Instant::now());
        tokio::select! {
            _ = tokio::time::sleep(sleep_dur) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
            }
            Some((bytes, src, dst, from_turn)) = udp_rx.recv() => {
                let mut batch = vec![(bytes, src, dst, from_turn)];
                while batch.len() < 64 {
                    match udp_rx.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(_) => break,
                    }
                }
                let rx_now = Instant::now();
                for (bytes, src, dst, from_turn) in batch {
                    let packet = if from_turn {
                        if let Some(tc) = turn.as_mut() {
                            tc.handle_packet(&bytes)
                                .await
                                .map(|(peer, payload)| (payload, peer, dst))
                        } else {
                            None
                        }
                    } else {
                        Some((bytes, src, dst))
                    };
                    if let Some((payload, real_src, real_dst)) = packet {
                        if let Ok(contents) = payload.as_slice().try_into() {
                            let _ = rtc.handle_input(Input::Receive(
                                rx_now,
                                Receive { proto: Protocol::Udp, source: real_src, destination: real_dst, contents },
                            ));
                        }
                    }
                }
            }
            msg = send_rx.recv() => {
                match msg {
                    Some(text) => {
                        let bytes = text.as_bytes();
                        if bytes.is_empty() {
                            pending_frames.push_back(vec![FRAME_LAST]);
                        } else {
                            let mut offset = 0;
                            while offset < bytes.len() {
                                let end = (offset + FRAGMENT_BYTES).min(bytes.len());
                                let kind = if end < bytes.len() { FRAME_MORE } else { FRAME_LAST };
                                let mut frame = Vec::with_capacity(1 + (end - offset));
                                frame.push(kind);
                                frame.extend_from_slice(&bytes[offset..end]);
                                pending_frames.push_back(frame);
                                offset = end;
                            }
                        }
                    }
                    None => break,
                }
            }
        }
    }
    if let Some(ref mut tc) = turn {
        tc.refresh(0).await;
    }
    session_task.abort();
    for t in readers {
        t.abort();
    }
    manager
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .grants
        .remove(&grant.grant_id);
}

#[allow(clippy::too_many_arguments)]
async fn run_peer_direct_reader(
    manager: Arc<PeerDirectManager>,
    router: Option<std::sync::Weak<CommandRouter>>,
    state: Arc<RwLock<RelayClientState>>,
    peer_daemon_id: String,
    caller_identity: Option<RelayCallerIdentity>,
    sender: RtcDialSender,
    mut incoming_rx: mpsc::Receiver<String>,
    in_flight: Arc<Mutex<Vec<String>>>,
) {
    while let Some(raw) = incoming_rx.recv().await {
        let Ok(frame) = serde_json::from_str::<PeerDirectWireFrame>(&raw) else {
            break;
        };
        match frame {
            PeerDirectWireFrame::PeerResponse {
                request_id,
                encrypted_response,
                error,
            } => {
                {
                    let mut list = in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(index) = list.iter().position(|id| id == &request_id) else {
                        continue;
                    };
                    list.swap_remove(index);
                }
                let waiter = state
                    .write()
                    .await
                    .pending_peer_requests
                    .remove(&request_id);
                if let Some(waiter) = waiter {
                    let _ = waiter.sender.send(RelayPeerResponseEnvelope {
                        from_daemon_id: peer_daemon_id.clone(),
                        encrypted_response,
                        error,
                    });
                }
            }
            PeerDirectWireFrame::PeerRequest {
                request_id,
                encrypted_request,
            } => {
                if let Some(router) = router.as_ref().and_then(|w| w.upgrade()) {
                    let state = Arc::clone(&state);
                    let from_id = peer_daemon_id.clone();
                    let identity = caller_identity.clone();
                    let reply_sender = sender.clone();
                    tokio::spawn(async move {
                        let outcome =
                            Box::pin(super::peer_requests::handle_daemon_peer_request_inner(
                                &router,
                                &state,
                                &from_id,
                                identity,
                                encrypted_request,
                                true,
                            ))
                            .await;
                        let resp_frame = PeerDirectWireFrame::PeerResponse {
                            request_id,
                            encrypted_response: outcome.encrypted_response,
                            error: outcome.error,
                        };
                        if let Ok(text) = serde_json::to_string(&resp_frame) {
                            let _ = reply_sender.send_text(text).await;
                        }
                    });
                }
            }
            PeerDirectWireFrame::PeerEvent { encrypted_event } => {
                if let Some(router) = router.as_ref().and_then(|w| w.upgrade()) {
                    let state = Arc::clone(&state);
                    let from_id = peer_daemon_id.clone();
                    let identity = caller_identity.clone();
                    tokio::spawn(async move {
                        let _ = super::peer_events::handle_daemon_peer_event(
                            &router,
                            &state,
                            &from_id,
                            identity,
                            encrypted_event,
                        )
                        .await;
                    });
                }
            }
            PeerDirectWireFrame::Close { .. } => break,
            _ => {}
        }
    }
    manager.remove_link(&peer_daemon_id);
    // Wake any in-flight direct requests immediately with a retryable error so
    // callers fail over to the relay instead of waiting out a long timeout.
    let stranded = {
        let mut list = in_flight.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *list)
    };
    if !stranded.is_empty() {
        let mut guard = state.write().await;
        for req_id in stranded {
            if let Some(waiter) = guard.pending_peer_requests.remove(&req_id) {
                let _ = waiter.sender.send(RelayPeerResponseEnvelope {
                    from_daemon_id: peer_daemon_id.clone(),
                    encrypted_response: None,
                    error: Some(relay_error(
                        "peer_direct_disconnected",
                        "direct peer channel disconnected; retry over relay",
                        true,
                    )),
                });
            }
        }
    }
}

async fn resolve_relay_stun(config: &DaemonConfig) -> Vec<SocketAddr> {
    let Some(relay_url) = config.relay_url.as_deref() else {
        return Vec::new();
    };
    let Some(host) = url::Url::parse(relay_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_owned()))
    else {
        return Vec::new();
    };
    let port = std::env::var(super::local_browser::rtc::STUN_PORT_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(stun::DEFAULT_PORT);
    match timeout(STUN_WAIT, tokio::net::lookup_host((host, port))).await {
        Ok(Ok(addrs)) => addrs.collect(),
        _ => Vec::new(),
    }
}

async fn stun_lookup_quick(
    socket: Arc<UdpSocket>,
    base: SocketAddr,
    server: SocketAddr,
) -> Option<(SocketAddr, SocketAddr)> {
    let tx: [u8; 12] = rand::random();
    let _ = socket.send_to(&stun::binding_request(tx), server).await;
    let mut buf = [0_u8; 512];
    let deadline = Instant::now() + STUN_WAIT;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(Ok((len, _))) = timeout(remaining, socket.recv_from(&mut buf)).await else {
            break;
        };
        if let Some(mapped) = stun::mapped_address(&buf[..len], tx) {
            return Some((mapped, base));
        }
    }
    None
}

fn random_token() -> String {
    let mut bytes = [0_u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn dedup_run_executes_once_across_inflight_and_completed_replay() {
        let manager = Arc::new(PeerDirectManager::default());
        let payload = EncryptedRelayPayload {
            sender_public_key: "pk-sender".into(),
            nonce: "nonce-1234567890".into(),
            ciphertext: "ciphertext-mutation-1".into(),
        };
        let key = peer_request_dedup_key("kernel-home", &payload);
        let executions = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = oneshot::channel::<()>();

        let m1 = Arc::clone(&manager);
        let k1 = key.clone();
        let e1 = Arc::clone(&executions);
        let first = tokio::spawn(async move {
            m1.dedup_run_checked(
                k1,
                || async { Ok(()) },
                || async move {
                    e1.fetch_add(1, Ordering::SeqCst);
                    let _ = release_rx.await;
                    RelayRequestOutcome {
                        display_event: None,
                        encrypted_response: Some(EncryptedRelayPayload {
                            sender_public_key: "pk-worker".into(),
                            nonce: "resp-nonce".into(),
                            ciphertext: "ok-once".into(),
                        }),
                        error: None,
                    }
                },
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        // Concurrent relay fallback arrives while direct execution is still in flight
        let m2 = Arc::clone(&manager);
        let k2 = key.clone();
        let e2 = Arc::clone(&executions);
        let second = tokio::spawn(async move {
            m2.dedup_run_checked(
                k2,
                || async { Ok(()) },
                || async move {
                    e2.fetch_add(1, Ordering::SeqCst);
                    unreachable!("concurrent replay must coalesce onto in-flight execution")
                },
            )
            .await
        });

        let _ = release_tx.send(());
        let r1 = first.await.unwrap();
        let r2 = second.await.unwrap();
        assert_eq!(executions.load(Ordering::SeqCst), 1);
        assert_eq!(
            r1.encrypted_response
                .as_ref()
                .map(|p| p.ciphertext.as_str()),
            Some("ok-once")
        );
        assert_eq!(
            r2.encrypted_response
                .as_ref()
                .map(|p| p.ciphertext.as_str()),
            Some("ok-once")
        );

        // Post-completion relay fallback also returns cached outcome without re-executing
        let r3 = manager
            .dedup_run_checked(
                key,
                || async { Ok(()) },
                || async {
                    executions.fetch_add(1, Ordering::SeqCst);
                    unreachable!("completed replay must return cached outcome")
                },
            )
            .await;
        assert_eq!(executions.load(Ordering::SeqCst), 1);
        assert_eq!(
            r3.encrypted_response
                .as_ref()
                .map(|p| p.ciphertext.as_str()),
            Some("ok-once")
        );
    }

    #[tokio::test]
    async fn dedup_run_never_evicts_unexpired_records_and_applies_backpressure() {
        let manager = PeerDirectManager::default();
        let mk_key = |nonce: &str| {
            peer_request_dedup_key(
                "kernel-home",
                &EncryptedRelayPayload {
                    sender_public_key: "pk-sender".into(),
                    nonce: nonce.into(),
                    ciphertext: "mutation".into(),
                },
            )
        };
        let mk_ok = |tag: &str| RelayRequestOutcome {
            display_event: None,
            encrypted_response: Some(EncryptedRelayPayload {
                sender_public_key: "pk-worker".into(),
                nonce: "r".into(),
                ciphertext: tag.into(),
            }),
            error: None,
        };
        let k1 = mk_key("n1");
        let k2 = mk_key("n2");
        let k3 = mk_key("n3");

        let r1 = manager
            .dedup_run_checked_with_limit(
                k1.clone(),
                2,
                || async { Ok(()) },
                || async { mk_ok("ok-1") },
            )
            .await;
        assert_eq!(r1.encrypted_response.unwrap().ciphertext, "ok-1");
        let r2 = manager
            .dedup_run_checked_with_limit(
                k2.clone(),
                2,
                || async { Ok(()) },
                || async { mk_ok("ok-2") },
            )
            .await;
        assert_eq!(r2.encrypted_response.unwrap().ciphertext, "ok-2");

        // 3rd distinct request hits capacity limit -> retryable backpressure, never executes and never evicts k1/k2
        let exec3 = AtomicUsize::new(0);
        let r3 = manager
            .dedup_run_checked_with_limit(
                k3,
                2,
                || async { Ok(()) },
                || async {
                    exec3.fetch_add(1, Ordering::SeqCst);
                    mk_ok("should-not-run")
                },
            )
            .await;
        assert_eq!(exec3.load(Ordering::SeqCst), 0);
        assert_eq!(
            r3.error.as_ref().map(|e| (e.code.as_str(), e.retryable)),
            Some(("peer_dedup_capacity_exhausted", true))
        );

        // Both k1 and k2 replay records MUST still be intact!
        let replay1 = manager
            .dedup_run_checked_with_limit(
                k1,
                2,
                || async { Ok(()) },
                || async { unreachable!("k1 record must not have been evicted") },
            )
            .await;
        assert_eq!(replay1.encrypted_response.unwrap().ciphertext, "ok-1");
    }

    #[tokio::test]
    async fn dedup_run_rechecks_authorization_on_cached_and_coalesced_replay() {
        let manager = Arc::new(PeerDirectManager::default());
        let authorized = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let key = peer_request_dedup_key(
            "kernel-home",
            &EncryptedRelayPayload {
                sender_public_key: "pk-sender".into(),
                nonce: "nonce-auth".into(),
                ciphertext: "secret-read".into(),
            },
        );
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let auth_check = {
            let authorized = Arc::clone(&authorized);
            move || {
                let authorized = Arc::clone(&authorized);
                async move {
                    if authorized.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        Err(RelayRequestOutcome {
                            display_event: None,
                            encrypted_response: None,
                            error: Some(relay_error("unauthorized", "access revoked", false)),
                        })
                    }
                }
            }
        };

        let m1 = Arc::clone(&manager);
        let k1 = key.clone();
        let c1 = auth_check.clone();
        let first = tokio::spawn(async move {
            m1.dedup_run_checked(k1, c1, || async move {
                let _ = release_rx.await;
                RelayRequestOutcome {
                    display_event: None,
                    encrypted_response: Some(EncryptedRelayPayload {
                        sender_public_key: "pk-worker".into(),
                        nonce: "rn".into(),
                        ciphertext: "sensitive-data".into(),
                    }),
                    error: None,
                }
            })
            .await
        });

        tokio::time::sleep(Duration::from_millis(20)).await;
        // Second caller coalesces while still authorized, then access is revoked before completion!
        let m2 = Arc::clone(&manager);
        let k2 = key.clone();
        let c2 = auth_check.clone();
        let coalesced = tokio::spawn(async move {
            m2.dedup_run_checked(k2, c2, || async { unreachable!() })
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        authorized.store(false, Ordering::SeqCst);
        let _ = release_tx.send(());

        let _ = first.await.unwrap();
        let coalesced_res = coalesced.await.unwrap();
        assert!(coalesced_res.encrypted_response.is_none());
        assert_eq!(
            coalesced_res.error.as_ref().map(|e| e.code.as_str()),
            Some("unauthorized")
        );

        // Subsequent completed cache hit must also be denied!
        let cached_res = manager
            .dedup_run_checked(key, auth_check, || async { unreachable!() })
            .await;
        assert!(cached_res.encrypted_response.is_none());
        assert_eq!(
            cached_res.error.as_ref().map(|e| e.code.as_str()),
            Some("unauthorized")
        );
    }

    #[test]
    fn renew_peer_direct_lease_refreshes_cached_caller_identity() {
        let manager = PeerDirectManager::default();
        let now_ms = crate::session::unix_epoch_ms();
        let sender_pk = "pk-home-sender";
        let thumbprint = crate::runtime::terminal_pairings::public_key_thumbprint(sender_pk);
        let expired_identity = RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: "machine-home".to_string(),
            subject_kind: chariox_relay::RelaySubjectKind::Machine,
            user_id: Some("user-1".to_string()),
            token_id: Some("tok-old".to_string()),
            public_key_thumbprint: Some(thumbprint.clone()),
            expires_at_ms: 1,
        };
        let renewed_identity = RelayCallerIdentity {
            token_id: Some("tok-fresh".to_string()),
            expires_at_ms: u64::MAX,
            ..expired_identity.clone()
        };
        {
            let mut guard = manager.inner.lock().unwrap();
            guard.leases.insert(
                "grant-1".to_string(),
                ActivePeerLease {
                    peer_daemon_id: "kernel-home".to_string(),
                    peer_public_key: sender_pk.to_string(),
                    caller_identity: Some(expired_identity),
                    next_sequence: 1,
                    expires_at_ms: now_ms.saturating_add(PEER_DIRECT_GRANT_TTL_MS),
                },
            );
        }
        let dummy_payload = EncryptedRelayPayload {
            sender_public_key: sender_pk.to_string(),
            nonce: "nonce".to_string(),
            ciphertext: "ciphertext".to_string(),
        };
        let before = manager.lease_caller_identity("grant-1");
        assert!(
            super::super::sender_identity::require_bound_daemon_sender(
                before.as_ref(),
                &dummy_payload
            )
            .is_err(),
            "stale initial identity should be rejected once expired"
        );

        let renewed = manager
            .renew_peer_direct_lease(
                "kernel-home",
                sender_pk,
                "grant-1",
                1,
                Some(renewed_identity.clone()),
            )
            .expect("lease renewal should succeed");
        assert!(matches!(
            renewed,
            RelayPeerResponse::PeerDirectLeaseRenewed {
                next_sequence: 2,
                ..
            }
        ));

        let after = manager.lease_caller_identity("grant-1");
        assert_eq!(
            after.as_ref().and_then(|id| id.token_id.as_deref()),
            Some("tok-fresh")
        );
        assert!(
            super::super::sender_identity::require_bound_daemon_sender(
                after.as_ref(),
                &dummy_payload
            )
            .is_ok(),
            "renewed relay identity must be used for subsequent direct peer requests"
        );
    }

    #[test]
    fn renew_peer_direct_lease_rejects_expired_caller_identity() {
        let manager = PeerDirectManager::default();
        let now_ms = crate::session::unix_epoch_ms();
        let sender_pk = "pk-home-sender";
        let thumbprint = crate::runtime::terminal_pairings::public_key_thumbprint(sender_pk);
        let initial_identity = RelayCallerIdentity {
            realm_id: "realm-1".to_string(),
            subject: "machine-home".to_string(),
            subject_kind: chariox_relay::RelaySubjectKind::Machine,
            user_id: Some("user-1".to_string()),
            token_id: Some("tok-live".to_string()),
            public_key_thumbprint: Some(thumbprint),
            expires_at_ms: u64::MAX,
        };
        {
            let mut guard = manager.inner.lock().unwrap();
            guard.leases.insert(
                "grant-1".to_string(),
                ActivePeerLease {
                    peer_daemon_id: "kernel-home".to_string(),
                    peer_public_key: sender_pk.to_string(),
                    caller_identity: Some(initial_identity.clone()),
                    next_sequence: 1,
                    expires_at_ms: now_ms.saturating_add(PEER_DIRECT_GRANT_TTL_MS),
                },
            );
        }
        let expired_identity = RelayCallerIdentity {
            token_id: Some("tok-expired".to_string()),
            expires_at_ms: 1,
            ..initial_identity.clone()
        };
        let err = manager
            .renew_peer_direct_lease(
                "kernel-home",
                sender_pk,
                "grant-1",
                1,
                Some(expired_identity),
            )
            .expect_err("expired caller identity must not renew a direct lease");
        assert_eq!(err.code, "unauthorized");
        assert!(is_expired_relay_identity_error(&err));
        assert_eq!(
            manager
                .lease_caller_identity("grant-1")
                .and_then(|id| id.token_id),
            Some("tok-live".to_string())
        );
        // Sequence must remain unadvanced so a subsequent fresh renewal succeeds.
        let ok = manager
            .renew_peer_direct_lease(
                "kernel-home",
                sender_pk,
                "grant-1",
                1,
                Some(initial_identity),
            )
            .expect("fresh caller identity should still renew");
        assert!(matches!(
            ok,
            RelayPeerResponse::PeerDirectLeaseRenewed {
                next_sequence: 2,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn notify_relay_identity_refreshed_wakes_subscribed_renewal_loops() {
        let manager = PeerDirectManager::default();
        let mut rx = manager.subscribe_relay_identity_refresh();
        assert_eq!(*rx.borrow(), 0);
        manager.notify_relay_identity_refreshed();
        timeout(Duration::from_secs(1), rx.changed())
            .await
            .expect("renewal subscriber should wake immediately")
            .expect("watch channel stays open");
        assert_eq!(*rx.borrow(), 1);
    }
}
