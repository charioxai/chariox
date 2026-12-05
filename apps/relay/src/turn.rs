//! RFC 8656 TURN over UDP multiplexed on the relay's STUN port (3478).
//!
//! Security & architecture invariants:
//! - Short-lived credentials minted from verified relay sessions using an
//!   ephemeral per-process random key (no static TURN secret; self-hosted
//!   relays get TURN with zero extra setup).
//! - Peers are permitted ONLY for an admitted session in the same realm (or an
//!   active TURN relay allocation belonging to an admitted peer in that realm);
//!   loopback, unspecified, multicast, and link-local/metadata IPs are refused.
//! - Relayed datagrams are opaque (DTLS runs end-to-end); the relay never sees
//!   application payloads.
//! - Every relayed byte is counted by `UsageMeter` under `TURN_SCOPE` for the
//!   admitting realm.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::Sha256;
use std::io::Read;
use tokio::net::UdpSocket;

fn fill_random(buf: &mut [u8]) {
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(buf).is_ok() {
            return;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for (i, b) in buf.iter_mut().enumerate() {
        *b = ((nanos >> ((i % 16) * 8)) ^ (i as u128 * 0x9e37)) as u8;
    }
}

use crate::auth::RelayRevocationRegistry;
use crate::meter::{Direction, UsageMeter, TURN_SCOPE};
use crate::protocol::RelayIceServer;
use crate::stun;

type HmacSha1 = Hmac<Sha1>;
type HmacSha256 = Hmac<Sha256>;

pub const TURN_REALM: &str = "chariox";
pub const DEFAULT_PORT_RANGE_START: u16 = 49_152;
pub const DEFAULT_PORT_RANGE_END: u16 = 65_535;
const DEFAULT_ALLOCATION_LIFETIME_SECS: u32 = 600;
const MAX_ALLOCATION_LIFETIME_SECS: u32 = 600;
const MAX_CREDENTIAL_TTL_SECS: u64 = 600;
const PERMISSION_LIFETIME: Duration = Duration::from_secs(300);
const CHANNEL_LIFETIME: Duration = Duration::from_secs(600);
const NONCE_LIFETIME_SECS: u64 = 600;
const MAX_ALLOCATIONS: usize = 2048;
const MAX_SESSIONS: usize = 8192;

const MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const HEADER_BYTES: usize = 20;

// STUN / TURN message types
pub const MSG_ALLOCATE_REQUEST: u16 = 0x0003;
pub const MSG_ALLOCATE_SUCCESS: u16 = 0x0103;
pub const MSG_ALLOCATE_ERROR: u16 = 0x0113;
pub const MSG_REFRESH_REQUEST: u16 = 0x0004;
pub const MSG_REFRESH_SUCCESS: u16 = 0x0104;
pub const MSG_REFRESH_ERROR: u16 = 0x0114;
pub const MSG_CREATE_PERMISSION_REQUEST: u16 = 0x0008;
pub const MSG_CREATE_PERMISSION_SUCCESS: u16 = 0x0108;
pub const MSG_CREATE_PERMISSION_ERROR: u16 = 0x0118;
pub const MSG_CHANNEL_BIND_REQUEST: u16 = 0x0009;
pub const MSG_CHANNEL_BIND_SUCCESS: u16 = 0x0109;
pub const MSG_CHANNEL_BIND_ERROR: u16 = 0x0119;
pub const MSG_SEND_INDICATION: u16 = 0x0016;
pub const MSG_DATA_INDICATION: u16 = 0x0017;

// STUN / TURN attribute types
pub const ATTR_USERNAME: u16 = 0x0006;
pub const ATTR_MESSAGE_INTEGRITY: u16 = 0x0008;
pub const ATTR_ERROR_CODE: u16 = 0x0009;
pub const ATTR_CHANNEL_NUMBER: u16 = 0x000c;
pub const ATTR_LIFETIME: u16 = 0x000d;
pub const ATTR_XOR_PEER_ADDRESS: u16 = 0x0012;
pub const ATTR_DATA: u16 = 0x0013;
pub const ATTR_REALM: u16 = 0x0014;
pub const ATTR_NONCE: u16 = 0x0015;
pub const ATTR_XOR_RELAYED_ADDRESS: u16 = 0x0016;
pub const ATTR_REQUESTED_TRANSPORT: u16 = 0x0019;
pub const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

const FAMILY_V4: u8 = 0x01;
const FAMILY_V6: u8 = 0x02;
const TRANSPORT_UDP: u8 = 17;

#[derive(Debug, Clone)]
pub struct TurnConfig {
    pub public_host: Option<String>,
    pub stun_port: u16,
    pub bind_ip: IpAddr,
    pub external_ip: Option<IpAddr>,
    pub port_range: (u16, u16),
    /// Test-only escape hatch so in-process loopback unit tests can exercise TURN.
    pub allow_loopback_peers: bool,
}

impl Default for TurnConfig {
    fn default() -> Self {
        Self {
            public_host: None,
            stun_port: stun::DEFAULT_PORT,
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            external_ip: None,
            port_range: (DEFAULT_PORT_RANGE_START, DEFAULT_PORT_RANGE_END),
            allow_loopback_peers: false,
        }
    }
}

#[derive(Debug, Clone)]
struct TurnSessionGrant {
    username: String,
    realm_id: String,
    subject: String,
    account_id: Option<String>,
    /// Original token ID bound immutably at admission (never overwritten).
    token_id: Option<String>,
    /// Additional token IDs minted by in-place renewals on the same live
    /// WebSocket connection for an active allocation; revoking any bound token
    /// immediately terminates the grant.
    renewed_token_ids: Vec<String>,
    daemon_id: Option<String>,
    /// Immutable deadline for opening NEW TURN allocations (`Allocate`).
    /// Never extended by renewals so an old credential cannot mint fresh
    /// allocations after its original lifetime.
    allocate_expires_at_ms: u64,
    /// Live authority deadline for maintaining an EXISTING allocation (extended
    /// only via same-connection renewal while that allocation is live).
    expires_at_ms: u64,
    is_daemon: bool,
    ws_peer: SocketAddr,
    /// True once the originating WebSocket connection has disconnected so future
    /// connections reusing the same ephemeral TCP port can never renew this grant.
    ws_detached: bool,
}

struct Allocation {
    grant: TurnSessionGrant,
    client_addr: SocketAddr,
    relay_addr: SocketAddr,
    relay_socket: Arc<UdpSocket>,
    expires_at: Instant,
    /// Permitted peer IPs -> expiry (RFC 8656 CreatePermission). Actual packet
    /// forwarding additionally validates live endpoint admission in both directions.
    permissions: HashMap<IpAddr, Instant>,
    /// Channel number (`0x4000..=0x7FFF`) -> (peer_addr, expiry).
    channels: HashMap<u16, (SocketAddr, Instant)>,
    /// Reverse map peer_addr -> channel number.
    peer_channels: HashMap<SocketAddr, u16>,
    task_abort: tokio::task::AbortHandle,
}

#[derive(Default)]
struct TurnInner {
    /// username -> live session grant minted for an admitted relay connection.
    /// Entries are removed on disconnect (`remove_connection`) and expiry.
    sessions: HashMap<String, TurnSessionGrant>,
    /// Active TURN relay addresses mapped to the owning grant so two
    /// symmetric-NAT peers can communicate ONLY with compatible same-realm
    /// allocations at their exact `(ip, port)`.
    relay_addrs: HashMap<SocketAddr, TurnSessionGrant>,
    /// Active allocation client UDP endpoints (`client_addr -> username`).
    /// Bound strictly to a live allocation: inserted on Allocate, rejected on
    /// conflicting ownership, and removed immediately when the allocation ends
    /// (release, expiry, or teardown) so NAT port reuse can never inherit old
    /// authorization.
    client_endpoints: HashMap<SocketAddr, String>,
    /// `client_addr` -> active TURN allocation.
    allocations: HashMap<SocketAddr, Arc<Mutex<Allocation>>>,
    next_port_cursor: u16,
}

pub struct TurnService {
    config: Mutex<TurnConfig>,
    ephemeral_key: [u8; 32],
    meter: UsageMeter,
    revocations: RelayRevocationRegistry,
    inner: Mutex<TurnInner>,
}

impl std::fmt::Debug for TurnService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let allocs = self.inner.lock().map(|g| g.allocations.len()).unwrap_or(0);
        f.debug_struct("TurnService")
            .field("active_allocations", &allocs)
            .finish()
    }
}

impl TurnService {
    pub fn new(
        config: TurnConfig,
        meter: UsageMeter,
        revocations: RelayRevocationRegistry,
    ) -> Arc<Self> {
        let mut ephemeral_key = [0_u8; 32];
        fill_random(&mut ephemeral_key);
        Arc::new(Self {
            config: Mutex::new(config),
            ephemeral_key,
            meter,
            revocations,
            inner: Mutex::new(TurnInner::default()),
        })
    }

    pub fn update_network(
        &self,
        bind_addr: SocketAddr,
        external_ip: Option<IpAddr>,
        port_range: (u16, u16),
    ) {
        let mut cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.stun_port = bind_addr.port();
        cfg.bind_ip = bind_addr.ip();
        cfg.external_ip = external_ip;
        cfg.port_range = port_range;
        if cfg.public_host.is_none() && !bind_addr.ip().is_unspecified() {
            cfg.public_host = Some(bind_addr.ip().to_string());
        }
    }

    pub fn set_public_host(&self, host: Option<String>) {
        let mut cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.public_host = host;
    }

    pub fn is_active(&self) -> bool {
        let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.stun_port != 0 && (cfg.public_host.is_some() || !cfg.bind_ip.is_unspecified())
    }

    /// Mints short-lived TURN credentials for an admitted client or kernel session
    /// tied to `ws_peer` so disconnect or revocation immediately ends TURN authority.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_session(
        &self,
        realm_id: &str,
        daemon_id: Option<&str>,
        ws_peer: SocketAddr,
        subject: &str,
        account_id: Option<String>,
        token_id: Option<String>,
        token_expires_at_ms: u64,
        is_daemon: bool,
    ) -> Vec<RelayIceServer> {
        let now_ms = unix_epoch_ms();
        let max_exp_ms = now_ms.saturating_add(MAX_CREDENTIAL_TTL_SECS * 1000);
        let expires_at_ms = if token_expires_at_ms == 0 {
            max_exp_ms
        } else {
            token_expires_at_ms.min(max_exp_ms)
        };
        if expires_at_ms <= now_ms {
            return Vec::new();
        }
        if self.revocations.is_session_revoked(
            token_id.as_deref(),
            account_id.as_deref(),
            subject,
            now_ms,
        ) {
            return Vec::new();
        }
        let exp_sec = expires_at_ms / 1000;
        let mut tag_bytes = [0_u8; 12];
        fill_random(&mut tag_bytes);
        let tag = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tag_bytes);
        let username = format!("{exp_sec}:{tag}");
        let credential = self.derive_credential(&username);

        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.sessions.retain(|_, s| s.expires_at_ms > now_ms);
            // Renew ONLY live, unexpired allocations belonging to the EXACT SAME
            // still-attached WebSocket connection (`ws_peer` && `!ws_detached`).
            // Independent sign-ins and unallocated credentials are never extended,
            // and original `token_id` bindings are preserved immutably so revoking
            // an older token still terminates its credentials/allocations.
            let daemon_id_owned = daemon_id.map(str::to_string);
            let now_inst = Instant::now();
            let renewable_usernames: HashSet<String> = inner
                .allocations
                .values()
                .filter_map(|alloc| {
                    let g = alloc.lock().unwrap_or_else(|e| e.into_inner());
                    (g.expires_at > now_inst
                        && !g.grant.ws_detached
                        && g.grant.ws_peer == ws_peer
                        && g.grant.realm_id == realm_id
                        && g.grant.daemon_id == daemon_id_owned
                        && g.grant.is_daemon == is_daemon
                        && g.grant.subject == subject)
                        .then(|| g.grant.username.clone())
                })
                .collect();
            for existing in inner.sessions.values_mut() {
                if renewable_usernames.contains(&existing.username)
                    && !existing.ws_detached
                    && existing.ws_peer == ws_peer
                    && !self.is_grant_revoked(existing, now_ms)
                {
                    existing.expires_at_ms = existing.expires_at_ms.max(expires_at_ms);
                    if let Some(ref tid) = token_id {
                        if existing.token_id.as_deref() != Some(tid.as_str())
                            && !existing.renewed_token_ids.iter().any(|t| t == tid)
                        {
                            existing.renewed_token_ids.push(tid.clone());
                        }
                    }
                }
            }
            for alloc in inner.allocations.values() {
                let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
                if renewable_usernames.contains(&g.grant.username)
                    && !g.grant.ws_detached
                    && g.grant.ws_peer == ws_peer
                    && !self.is_grant_revoked(&g.grant, now_ms)
                {
                    g.grant.expires_at_ms = g.grant.expires_at_ms.max(expires_at_ms);
                    if let Some(ref tid) = token_id {
                        if g.grant.token_id.as_deref() != Some(tid.as_str())
                            && !g.grant.renewed_token_ids.iter().any(|t| t == tid)
                        {
                            g.grant.renewed_token_ids.push(tid.clone());
                        }
                    }
                }
            }
            for relay_grant in inner.relay_addrs.values_mut() {
                if renewable_usernames.contains(&relay_grant.username)
                    && !relay_grant.ws_detached
                    && relay_grant.ws_peer == ws_peer
                    && !self.is_grant_revoked(relay_grant, now_ms)
                {
                    relay_grant.expires_at_ms = relay_grant.expires_at_ms.max(expires_at_ms);
                    if let Some(ref tid) = token_id {
                        if relay_grant.token_id.as_deref() != Some(tid.as_str())
                            && !relay_grant.renewed_token_ids.iter().any(|t| t == tid)
                        {
                            relay_grant.renewed_token_ids.push(tid.clone());
                        }
                    }
                }
            }
            while inner.sessions.len() >= MAX_SESSIONS {
                if let Some(oldest) = inner
                    .sessions
                    .iter()
                    .min_by_key(|(_, s)| s.expires_at_ms)
                    .map(|(k, _)| k.clone())
                {
                    inner.sessions.remove(&oldest);
                } else {
                    break;
                }
            }
            inner.sessions.insert(
                username.clone(),
                TurnSessionGrant {
                    username: username.clone(),
                    realm_id: realm_id.to_string(),
                    subject: subject.to_string(),
                    account_id,
                    token_id,
                    renewed_token_ids: Vec::new(),
                    daemon_id: daemon_id_owned,
                    allocate_expires_at_ms: expires_at_ms,
                    expires_at_ms,
                    is_daemon,
                    ws_peer,
                    ws_detached: false,
                },
            );
        }

        let cfg = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if cfg.stun_port == 0 {
            return Vec::new();
        }
        let host = cfg
            .public_host
            .clone()
            .or_else(|| (!cfg.bind_ip.is_unspecified()).then(|| cfg.bind_ip.to_string()))
            .unwrap_or_default();
        let host_fmt = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let mut servers = vec![RelayIceServer {
            urls: vec![format!("stun:{host_fmt}:{}", cfg.stun_port)],
            username: None,
            credential: None,
            expires_at_ms: None,
        }];
        // Only advertise TURN if we can resolve a usable non-unspecified relayed address.
        if self.resolve_advertised_ip(ws_peer).is_some() {
            servers.push(RelayIceServer {
                urls: vec![format!("turn:{host_fmt}:{}?transport=udp", cfg.stun_port)],
                username: Some(username),
                credential: Some(credential),
                expires_at_ms: Some(expires_at_ms),
            });
        }
        servers
    }

    /// Removes TURN sessions and tears down active allocations belonging to a
    /// disconnected daemon WebSocket connection immediately. For clients that
    /// close their WebSocket as part of migrating off WSS onto TURN/WebRTC,
    /// active TURN allocations remain live until their short `expires_at_ms`,
    /// revocation, or target daemon disconnect; unallocated client grants are
    /// capped to a brief 30s migration window instead of remaining immortal.
    pub fn remove_connection(&self, ws_peer: SocketAddr) {
        let now_ms = unix_epoch_ms();
        let grace_deadline_ms = now_ms.saturating_add(30_000);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let active_client_usernames: HashSet<String> = inner
            .allocations
            .values()
            .filter_map(|alloc| {
                let guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
                (!guard.grant.is_daemon && guard.grant.ws_peer == ws_peer)
                    .then(|| guard.grant.username.clone())
            })
            .collect();
        inner.sessions.retain(|username, grant| {
            if grant.ws_peer != ws_peer {
                return true;
            }
            if grant.is_daemon {
                return false;
            }
            grant.ws_detached = true;
            if !active_client_usernames.contains(username) {
                grant.allocate_expires_at_ms = grant.allocate_expires_at_ms.min(grace_deadline_ms);
                grant.expires_at_ms = grant.expires_at_ms.min(grace_deadline_ms);
            }
            grant.expires_at_ms > now_ms
        });
        let mut removed = Vec::new();
        inner.allocations.retain(|client_addr, alloc| {
            let mut guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
            if guard.grant.ws_peer == ws_peer {
                if guard.grant.is_daemon {
                    removed.push((*client_addr, guard.relay_addr, guard.task_abort.clone()));
                    return false;
                }
                guard.grant.ws_detached = true;
            }
            true
        });
        for (client_addr, relay_addr, abort) in removed {
            inner.client_endpoints.remove(&client_addr);
            inner.relay_addrs.remove(&relay_addr);
            abort.abort();
        }
        for relay_grant in inner.relay_addrs.values_mut() {
            if relay_grant.ws_peer == ws_peer && !relay_grant.is_daemon {
                relay_grant.ws_detached = true;
            }
        }
    }

    fn is_grant_revoked(&self, grant: &TurnSessionGrant, now_ms: u64) -> bool {
        if self.revocations.is_session_revoked(
            grant.token_id.as_deref(),
            grant.account_id.as_deref(),
            &grant.subject,
            now_ms,
        ) {
            return true;
        }
        grant.renewed_token_ids.iter().any(|tid| {
            self.revocations.is_session_revoked(
                Some(tid.as_str()),
                grant.account_id.as_deref(),
                &grant.subject,
                now_ms,
            )
        })
    }

    fn derive_credential(&self, username: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(&self.ephemeral_key).expect("HMAC key");
        mac.update(username.as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    fn issue_nonce(&self, client: SocketAddr) -> String {
        let exp = unix_epoch_secs() + NONCE_LIFETIME_SECS;
        let payload = format!("{exp}:{}", client.ip());
        let mut mac = HmacSha256::new_from_slice(&self.ephemeral_key).expect("HMAC key");
        mac.update(b"nonce:");
        mac.update(payload.as_bytes());
        let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(&mac.finalize().into_bytes()[..12]);
        format!("{exp}:{sig}")
    }

    fn verify_nonce(&self, nonce: &str, client: SocketAddr) -> bool {
        let Some((exp_str, sig)) = nonce.split_once(':') else {
            return false;
        };
        let Ok(exp) = exp_str.parse::<u64>() else {
            return false;
        };
        if exp < unix_epoch_secs() {
            return false;
        }
        let payload = format!("{exp}:{}", client.ip());
        let mut mac = HmacSha256::new_from_slice(&self.ephemeral_key).expect("HMAC key");
        mac.update(b"nonce:");
        mac.update(payload.as_bytes());
        let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(&mac.finalize().into_bytes()[..12]);
        sig == expected
    }

    /// Returns true if the daemon connection `ws_peer` has no fresh TURN
    /// credential with at least `lead_ms` remaining on its `Allocate` deadline
    /// (bounded by `identity_expires_at_ms`, or an active allocation nearing its
    /// authority deadline). Used by `DaemonHeartbeat` to refresh TURN
    /// credentials before the 10-minute cap without redundant mints.
    pub fn needs_daemon_refresh(
        &self,
        ws_peer: SocketAddr,
        lead_ms: u64,
        identity_expires_at_ms: u64,
    ) -> bool {
        let now_ms = unix_epoch_ms();
        if identity_expires_at_ms <= now_ms {
            return false;
        }
        let threshold_ms = now_ms.saturating_add(lead_ms).min(identity_expires_at_ms);
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let has_fresh_alloc_cred = inner.sessions.values().any(|s| {
            s.is_daemon
                && !s.ws_detached
                && s.ws_peer == ws_peer
                && s.allocate_expires_at_ms >= threshold_ms
                && !self.is_grant_revoked(s, now_ms)
        });
        if !has_fresh_alloc_cred {
            return true;
        }
        inner.allocations.values().any(|alloc| {
            let g = alloc.lock().unwrap_or_else(|e| e.into_inner());
            g.grant.is_daemon
                && !g.grant.ws_detached
                && g.grant.ws_peer == ws_peer
                && g.grant.expires_at_ms < threshold_ms
        })
    }

    fn verify_session_and_integrity(
        &self,
        packet: &[u8],
        attrs: &ParsedAttrs<'_>,
        client: SocketAddr,
        for_allocate: bool,
    ) -> Result<TurnSessionGrant, u16> {
        let Some(username) = attrs.username else {
            return Err(401);
        };
        let Some(realm) = attrs.realm else {
            return Err(401);
        };
        let Some(nonce) = attrs.nonce else {
            return Err(401);
        };
        let Some((mi_offset, mi_value)) = attrs.message_integrity else {
            return Err(401);
        };
        if realm != TURN_REALM {
            return Err(401);
        }
        if !self.verify_nonce(nonce, client) {
            return Err(438); // Stale Nonce
        }
        let now_ms = unix_epoch_ms();
        let grant = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.sessions.get(username).cloned()
        }
        .ok_or(401u16)?;
        let deadline_ms = if for_allocate {
            grant.allocate_expires_at_ms
        } else {
            grant.expires_at_ms
        };
        if deadline_ms <= now_ms {
            return Err(401);
        }
        if self.is_grant_revoked(&grant, now_ms) {
            return Err(401);
        }
        let password = self.derive_credential(username);
        let key = long_term_key(username, TURN_REALM, &password);
        if !verify_message_integrity(packet, mi_offset, mi_value, &key) {
            return Err(401);
        }
        Ok(grant)
    }

    fn is_grant_live_locked(
        &self,
        grant: &TurnSessionGrant,
        inner: &TurnInner,
        now_ms: u64,
    ) -> bool {
        if grant.expires_at_ms <= now_ms {
            return false;
        }
        if self.is_grant_revoked(grant, now_ms) {
            return false;
        }
        inner.sessions.contains_key(&grant.username)
    }

    fn grants_compatible(a: &TurnSessionGrant, b: &TurnSessionGrant) -> bool {
        if a.realm_id != b.realm_id {
            return false;
        }
        if a.is_daemon {
            if b.is_daemon {
                true
            } else {
                a.daemon_id.is_some() && a.daemon_id == b.daemon_id
            }
        } else {
            b.is_daemon && a.daemon_id.is_some() && a.daemon_id == b.daemon_id
        }
    }

    /// Strict peer admission check: only live, non-expired, non-revoked peers
    /// belonging to an admitted session in the SAME realm (and compatible target)
    /// are allowed. When `peer` is a TURN relay allocation on this server, exact
    /// `(ip, port)` membership is required (except port-0 `CreatePermission`, which
    /// is then re-checked at exact `(ip, port)` on every forwarded packet).
    fn is_peer_admitted_locked(
        &self,
        grant: &TurnSessionGrant,
        peer: SocketAddr,
        inner: &TurnInner,
        now_ms: u64,
    ) -> bool {
        let (allow_loopback, port_range, bind_ip, external_ip) = {
            let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
            (
                cfg.allow_loopback_peers,
                cfg.port_range,
                cfg.bind_ip,
                cfg.external_ip,
            )
        };
        if !is_routable_peer_ip(peer.ip(), allow_loopback) {
            return false;
        }
        if !self.is_grant_live_locked(grant, inner, now_ms) {
            return false;
        }
        // 1. Check active TURN allocations on this relay first!
        let now_inst = Instant::now();
        let client_endpoint_live = |ep: &SocketAddr, uname: &str| -> bool {
            let Some(other) = inner.sessions.get(uname) else {
                return false;
            };
            if !Self::grants_compatible(grant, other)
                || !self.is_grant_live_locked(other, inner, now_ms)
            {
                return false;
            }
            inner.allocations.get(ep).is_some_and(|alloc| {
                let guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
                guard.expires_at > now_inst && guard.grant.username == uname
            })
        };
        if peer.port() == 0 {
            if inner.relay_addrs.iter().any(|(addr, other)| {
                addr.ip() == peer.ip()
                    && Self::grants_compatible(grant, other)
                    && self.is_grant_live_locked(other, inner, now_ms)
            }) {
                return true;
            }
            // RFC 8656 CreatePermission is IP-scoped (port 0); allow installing
            // the permission only if a live compatible peer owns an active
            // allocation endpoint at `peer.ip()`. Every forwarded packet and
            // ChannelBind still enforces exact `(ip, port)` matching below.
            return inner
                .client_endpoints
                .iter()
                .any(|(ep, uname)| ep.ip() == peer.ip() && client_endpoint_live(ep, uname));
        } else if let Some(other) = inner.relay_addrs.get(&peer) {
            // Exact `(ip, port)` belongs to an active TURN allocation: NEVER fall
            // through to IP-only matching so cross-realm allocations sharing one
            // relay IP can never talk to each other.
            return Self::grants_compatible(grant, other)
                && self.is_grant_live_locked(other, inner, now_ms);
        }
        // Reject unallocated ports in our TURN port range on our own relay IP
        // (when not running in loopback test mode where OS ephemeral ports on
        // 127.0.0.1 overlap 49152..=65535; active allocations above are always
        // checked by exact `(ip, port)` regardless of `allow_loopback`).
        let is_relay_ip = external_ip == Some(peer.ip())
            || (!bind_ip.is_unspecified() && bind_ip == peer.ip())
            || inner.relay_addrs.keys().any(|addr| addr.ip() == peer.ip());
        if !allow_loopback
            && is_relay_ip
            && peer.port() >= port_range.0
            && peer.port() <= port_range.1
        {
            return false;
        }
        // 2. Direct peers MUST match an exact live allocation client endpoint
        // `(ip, port)` — removed immediately on allocation release/expiry so
        // shared-NAT port recycling never crosses peer boundaries.
        inner
            .client_endpoints
            .get(&peer)
            .is_some_and(|uname| client_endpoint_live(&peer, uname))
    }

    fn is_peer_admitted(&self, grant: &TurnSessionGrant, peer: SocketAddr) -> bool {
        let now_ms = unix_epoch_ms();
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(live_grant) = inner.sessions.get(&grant.username) else {
            return false;
        };
        self.is_peer_admitted_locked(live_grant, peer, &inner, now_ms)
    }

    /// Re-validates live session authority (including renewed expiry/token_id),
    /// revocation status, and exact peer endpoint membership before forwarding
    /// any datagram in either direction. Returns `Err(())` if the owning
    /// allocation itself lost authority and must be torn down immediately.
    fn authorize_forwarding(&self, grant: &TurnSessionGrant, peer: SocketAddr) -> Result<bool, ()> {
        let now_ms = unix_epoch_ms();
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(live_grant) = inner.sessions.get(&grant.username) else {
            return Err(());
        };
        if !self.is_grant_live_locked(live_grant, &inner, now_ms) {
            return Err(());
        }
        Ok(self.is_peer_admitted_locked(live_grant, peer, &inner, now_ms))
    }

    /// Selects a reachable IP from resolved candidate addresses whose address
    /// family strictly matches the allocation socket's bound family (`want_ipv4`).
    fn select_resolved_ip(
        addrs: impl IntoIterator<Item = SocketAddr>,
        want_ipv4: bool,
        client_is_private: bool,
    ) -> Option<IpAddr> {
        addrs.into_iter().map(|a| a.ip()).find(|ip| {
            !ip.is_unspecified()
                && ip.is_ipv4() == want_ipv4
                && (client_is_private || !is_private_or_loopback_ip(*ip))
        })
    }

    /// Derives a reachable, non-unspecified IP to advertise in `XOR-RELAYED-ADDRESS`
    /// whose address family strictly matches the allocation socket (`bind_ip`).
    /// For wildcard listeners behind NAT/containers with a configured DNS/IP
    /// `public_host`, resolves `public_host` (filtering to `bind_ip`'s IP family)
    /// instead of advertising an unreachable private NIC or an opposite-family address.
    fn resolve_advertised_ip(&self, client: SocketAddr) -> Option<IpAddr> {
        let (bind_ip, external_ip, public_host, stun_port) = {
            let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
            (
                cfg.bind_ip,
                cfg.external_ip,
                cfg.public_host.clone(),
                cfg.stun_port,
            )
        };
        let want_ipv4 = bind_ip.is_ipv4();
        let client_is_private = is_private_or_loopback_ip(client.ip());
        let usable_for_socket = |ip: IpAddr| -> bool {
            !ip.is_unspecified()
                && ip.is_ipv4() == want_ipv4
                && (client_is_private || !is_private_or_loopback_ip(ip))
        };
        if let Some(ip) = external_ip.filter(|ip| !ip.is_unspecified() && ip.is_ipv4() == want_ipv4)
        {
            return Some(ip);
        }
        if let Some(host) = public_host.as_deref() {
            let trimmed = host.trim_matches(['[', ']']);
            if let Ok(ip) = trimmed.parse::<IpAddr>() {
                if usable_for_socket(ip) {
                    return Some(ip);
                }
            } else if !trimmed.is_empty() {
                if let Ok(addrs) = (trimmed, stun_port.max(1)).to_socket_addrs() {
                    if let Some(ip) = Self::select_resolved_ip(addrs, want_ipv4, client_is_private)
                    {
                        return Some(ip);
                    }
                }
            }
        }
        if !bind_ip.is_unspecified() && usable_for_socket(bind_ip) {
            return Some(bind_ip);
        }
        // Derive routed local interface IP matching the bound socket's IP family.
        let targets: [SocketAddr; 2] = if want_ipv4 {
            let primary = match client.ip() {
                IpAddr::V4(_) => SocketAddr::new(client.ip(), client.port().max(1)),
                IpAddr::V6(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 80),
            };
            [
                primary,
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 80),
            ]
        } else {
            let primary = match client.ip() {
                IpAddr::V6(_) => SocketAddr::new(client.ip(), client.port().max(1)),
                IpAddr::V4(_) => SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
                    80,
                ),
            };
            [
                primary,
                SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
                    80,
                ),
            ]
        };
        let unspec = if want_ipv4 {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
        } else {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
        };
        for target in targets {
            if let Ok(probe) = std::net::UdpSocket::bind(unspec) {
                if probe.connect(target).is_ok() {
                    if let Ok(local) = probe.local_addr() {
                        if usable_for_socket(local.ip()) {
                            return Some(local.ip());
                        }
                    }
                }
            }
        }
        None
    }

    async fn bind_relay_socket(&self, client: SocketAddr) -> Option<(UdpSocket, SocketAddr)> {
        let advertised_ip = self.resolve_advertised_ip(client)?;
        let (bind_ip, (start, end)) = {
            let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
            (cfg.bind_ip, cfg.port_range)
        };
        if advertised_ip.is_ipv4() != bind_ip.is_ipv4() {
            return None;
        }
        let span = end.saturating_sub(start).saturating_add(1).max(1);
        let start_offset = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let cur = inner.next_port_cursor % span;
            inner.next_port_cursor = cur.wrapping_add(1) % span;
            cur
        };
        for attempt in 0..span.min(128) {
            let port = start.saturating_add((start_offset.wrapping_add(attempt)) % span);
            if let Ok(sock) = UdpSocket::bind(SocketAddr::new(bind_ip, port)).await {
                if let Ok(local) = sock.local_addr() {
                    let advertised = SocketAddr::new(advertised_ip, local.port());
                    return Some((sock, advertised));
                }
            }
        }
        // Fallback to ephemeral port if configured range is exhausted
        let sock = UdpSocket::bind(SocketAddr::new(bind_ip, 0)).await.ok()?;
        let local = sock.local_addr().ok()?;
        let advertised = SocketAddr::new(advertised_ip, local.port());
        Some((sock, advertised))
    }

    fn cleanup_expired(&self) {
        let now = Instant::now();
        let mut expired = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.allocations.retain(|client_addr, alloc| {
                let guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
                if guard.expires_at <= now {
                    expired.push((*client_addr, guard.relay_addr, guard.task_abort.clone()));
                    false
                } else {
                    true
                }
            });
            for (client_addr, relay_addr, abort) in expired {
                let removed_user = inner.client_endpoints.remove(&client_addr);
                inner.relay_addrs.remove(&relay_addr);
                abort.abort();
                if let Some(username) = removed_user {
                    if !inner.client_endpoints.values().any(|u| u == &username) {
                        if let Some(session) = inner.sessions.get_mut(&username) {
                            session.expires_at_ms = session.allocate_expires_at_ms;
                        }
                    }
                }
            }
        }
    }

    fn remove_allocation(&self, client: SocketAddr) {
        let (removed, removed_user) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let u = inner.client_endpoints.remove(&client);
            (inner.allocations.remove(&client), u)
        };
        if let Some(alloc) = removed {
            let guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
            let relay_addr = guard.relay_addr;
            guard.task_abort.abort();
            drop(guard);
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.relay_addrs.remove(&relay_addr);
            if let Some(username) = removed_user {
                if !inner.client_endpoints.values().any(|u| u == &username) {
                    if let Some(session) = inner.sessions.get_mut(&username) {
                        session.expires_at_ms = session.allocate_expires_at_ms;
                    }
                }
            }
        }
    }
}

/// Multiplexed STUN Binding + RFC 8656 TURN UDP server on port 3478.
pub async fn serve(socket: UdpSocket, turn: Arc<TurnService>) {
    let socket = Arc::new(socket);
    let mut buf = vec![0_u8; 4096];
    let mut last_prune = Instant::now();
    loop {
        if last_prune.elapsed() >= Duration::from_secs(15) {
            turn.cleanup_expired();
            last_prune = Instant::now();
        }
        let Ok((len, source)) = socket.recv_from(&mut buf).await else {
            continue;
        };
        let packet = &buf[..len];
        if packet.is_empty() {
            continue;
        }
        // RFC 8656 ChannelData: first two bits == 01 (0x4000..=0x7FFF)
        if (packet[0] & 0xc0) == 0x40 && packet.len() >= 4 {
            let channel = u16::from_be_bytes([packet[0], packet[1]]);
            let data_len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
            if packet.len() >= 4 + data_len {
                handle_channel_data(&turn, source, channel, &packet[4..4 + data_len]).await;
            }
            continue;
        }
        // Existing STUN Binding Request (unauthenticated)
        if let Some(response) = stun::binding_response(packet, source) {
            let _ = socket.send_to(&response, source).await;
            continue;
        }
        // TURN STUN messages
        let Some((msg_type, tx, body)) = parse_stun_header(packet) else {
            continue;
        };
        let attrs = parse_attrs(body, &tx);
        match msg_type {
            MSG_ALLOCATE_REQUEST => {
                handle_allocate(&socket, &turn, packet, tx, &attrs, source).await;
            }
            MSG_REFRESH_REQUEST => {
                handle_refresh(&socket, &turn, packet, tx, &attrs, source).await;
            }
            MSG_CREATE_PERMISSION_REQUEST => {
                handle_create_permission(&socket, &turn, packet, tx, &attrs, source).await;
            }
            MSG_CHANNEL_BIND_REQUEST => {
                handle_channel_bind(&socket, &turn, packet, tx, &attrs, source).await;
            }
            MSG_SEND_INDICATION => {
                handle_send_indication(&turn, &attrs, source).await;
            }
            _ => {}
        }
    }
}

async fn handle_allocate(
    main_socket: &Arc<UdpSocket>,
    turn: &Arc<TurnService>,
    packet: &[u8],
    tx: [u8; 12],
    attrs: &ParsedAttrs<'_>,
    source: SocketAddr,
) {
    let grant = match turn.verify_session_and_integrity(packet, attrs, source, true) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_ALLOCATE_ERROR,
                tx,
                code,
                if code == 438 {
                    "Stale Nonce"
                } else {
                    "Unauthorized"
                },
                Some(TURN_REALM),
                Some(&nonce),
            );
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
    };
    if attrs.requested_transport != Some(TRANSPORT_UDP) {
        let resp = build_error_response(
            MSG_ALLOCATE_ERROR,
            tx,
            442,
            "Unsupported Transport Protocol",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    // Check existing allocation for this 5-tuple: reject conflicting ownership
    // by another live session; retire any expired allocation first.
    if let Some(existing) = {
        let inner = turn.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.allocations.get(&source).cloned()
    } {
        let now_inst = Instant::now();
        let (expired, same_owner, relay_addr, remaining) = {
            let g = existing.lock().unwrap_or_else(|e| e.into_inner());
            (
                g.expires_at <= now_inst,
                g.grant.username == grant.username,
                g.relay_addr,
                g.expires_at.saturating_duration_since(now_inst).as_secs() as u32,
            )
        };
        if expired {
            turn.remove_allocation(source);
        } else if !same_owner {
            let resp = build_error_response(
                MSG_ALLOCATE_ERROR,
                tx,
                437,
                "Allocation Mismatch",
                None,
                None,
            );
            let _ = main_socket.send_to(&resp, source).await;
            return;
        } else {
            let key = long_term_key(
                &grant.username,
                TURN_REALM,
                &turn.derive_credential(&grant.username),
            );
            let resp = build_allocate_success(tx, relay_addr, source, remaining.max(1), &key);
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
    }

    if turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .len()
        >= MAX_ALLOCATIONS
    {
        let resp = build_error_response(
            MSG_ALLOCATE_ERROR,
            tx,
            486,
            "Allocation Quota Reached",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }

    let Some((relay_socket, relay_addr)) = turn.bind_relay_socket(source).await else {
        let resp = build_error_response(
            MSG_ALLOCATE_ERROR,
            tx,
            508,
            "Insufficient Capacity",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    let lifetime = attrs
        .lifetime
        .unwrap_or(DEFAULT_ALLOCATION_LIFETIME_SECS)
        .clamp(60, MAX_ALLOCATION_LIFETIME_SECS);
    let relay_socket = Arc::new(relay_socket);
    let main_sock_for_rx = Arc::clone(main_socket);
    let turn_for_rx = Arc::clone(turn);
    let relay_sock_for_rx = Arc::clone(&relay_socket);
    let realm_for_rx = grant.realm_id.clone();

    // Create placeholder abort handle, replace once task is spawned
    let alloc_slot: Arc<Mutex<Option<Arc<Mutex<Allocation>>>>> = Arc::new(Mutex::new(None));
    let alloc_slot_rx = Arc::clone(&alloc_slot);
    let rx_task = tokio::spawn(async move {
        let mut peer_buf = vec![0_u8; 4096];
        loop {
            let Ok((n, peer_addr)) = relay_sock_for_rx.recv_from(&mut peer_buf).await else {
                break;
            };
            let Some(alloc_arc) = alloc_slot_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            else {
                continue;
            };
            let (permitted, bound_channel, client_addr, grant_snapshot) = {
                let mut a = alloc_arc.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                if a.expires_at <= now {
                    break;
                }
                a.permissions.retain(|_, exp| *exp > now);
                let ok = a.permissions.contains_key(&peer_addr.ip());
                let ch = a.peer_channels.get(&peer_addr).copied();
                (ok, ch, a.client_addr, a.grant.clone())
            };
            if !permitted {
                continue;
            }
            match turn_for_rx.authorize_forwarding(&grant_snapshot, peer_addr) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(()) => {
                    turn_for_rx.remove_allocation(client_addr);
                    break;
                }
            }
            let payload = &peer_buf[..n];
            turn_for_rx
                .meter
                .record(&realm_for_rx, TURN_SCOPE, Direction::In, payload.len());
            let wire = if let Some(ch_num) = bound_channel {
                build_channel_data(ch_num, payload)
            } else {
                build_data_indication(peer_addr, payload)
            };
            turn_for_rx
                .meter
                .record(&realm_for_rx, TURN_SCOPE, Direction::Out, payload.len());
            let _ = main_sock_for_rx.send_to(&wire, client_addr).await;
        }
    });

    let allocation = Arc::new(Mutex::new(Allocation {
        grant: grant.clone(),
        client_addr: source,
        relay_addr,
        relay_socket,
        expires_at: Instant::now() + Duration::from_secs(u64::from(lifetime)),
        permissions: HashMap::new(),
        channels: HashMap::new(),
        peer_channels: HashMap::new(),
        task_abort: rx_task.abort_handle(),
    }));
    *alloc_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&allocation));
    {
        let mut inner = turn.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.allocations.insert(source, allocation);
        inner
            .client_endpoints
            .insert(source, grant.username.clone());
        inner.relay_addrs.insert(relay_addr, grant.clone());
    }
    let key = long_term_key(
        &grant.username,
        TURN_REALM,
        &turn.derive_credential(&grant.username),
    );
    let resp = build_allocate_success(tx, relay_addr, source, lifetime, &key);
    let _ = main_socket.send_to(&resp, source).await;
}

async fn handle_refresh(
    main_socket: &Arc<UdpSocket>,
    turn: &Arc<TurnService>,
    packet: &[u8],
    tx: [u8; 12],
    attrs: &ParsedAttrs<'_>,
    source: SocketAddr,
) {
    let grant = match turn.verify_session_and_integrity(packet, attrs, source, false) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_REFRESH_ERROR,
                tx,
                code,
                if code == 438 {
                    "Stale Nonce"
                } else {
                    "Unauthorized"
                },
                Some(TURN_REALM),
                Some(&nonce),
            );
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
    };
    let Some(alloc) = turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .get(&source)
        .cloned()
    else {
        let resp = build_error_response(
            MSG_REFRESH_ERROR,
            tx,
            437,
            "Allocation Mismatch",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    // Verify allocation ownership BEFORE mutating or tearing down (including lifetime=0).
    let wrong_owner = {
        let g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        g.grant.username != grant.username
    };
    if wrong_owner {
        let resp =
            build_error_response(MSG_REFRESH_ERROR, tx, 441, "Wrong Credentials", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    let requested = attrs.lifetime.unwrap_or(DEFAULT_ALLOCATION_LIFETIME_SECS);
    let granted = if requested == 0 {
        turn.remove_allocation(source);
        0
    } else {
        let secs = requested.min(MAX_ALLOCATION_LIFETIME_SECS);
        {
            let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
            g.grant.expires_at_ms = g.grant.expires_at_ms.max(grant.expires_at_ms);
            for tid in &grant.renewed_token_ids {
                if !g.grant.renewed_token_ids.iter().any(|t| t == tid) {
                    g.grant.renewed_token_ids.push(tid.clone());
                }
            }
            g.expires_at = Instant::now() + Duration::from_secs(u64::from(secs));
        }
        secs
    };
    let key = long_term_key(
        &grant.username,
        TURN_REALM,
        &turn.derive_credential(&grant.username),
    );
    let mut builder = StunBuilder::new(MSG_REFRESH_SUCCESS, tx);
    builder.add_u32(ATTR_LIFETIME, granted);
    let resp = builder.finish_signed(&key);
    let _ = main_socket.send_to(&resp, source).await;
}

async fn handle_create_permission(
    main_socket: &Arc<UdpSocket>,
    turn: &Arc<TurnService>,
    packet: &[u8],
    tx: [u8; 12],
    attrs: &ParsedAttrs<'_>,
    source: SocketAddr,
) {
    let grant = match turn.verify_session_and_integrity(packet, attrs, source, false) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_CREATE_PERMISSION_ERROR,
                tx,
                code,
                if code == 438 {
                    "Stale Nonce"
                } else {
                    "Unauthorized"
                },
                Some(TURN_REALM),
                Some(&nonce),
            );
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
    };
    let Some(alloc) = turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .get(&source)
        .cloned()
    else {
        let resp = build_error_response(
            MSG_CREATE_PERMISSION_ERROR,
            tx,
            437,
            "Allocation Mismatch",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    let wrong_owner = {
        let g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        g.grant.username != grant.username
    };
    if wrong_owner {
        let resp = build_error_response(
            MSG_CREATE_PERMISSION_ERROR,
            tx,
            441,
            "Wrong Credentials",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    if attrs.peer_addrs.is_empty() {
        let resp = build_error_response(
            MSG_CREATE_PERMISSION_ERROR,
            tx,
            400,
            "Bad Request",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    for peer in &attrs.peer_addrs {
        if !turn.is_peer_admitted(&grant, *peer) {
            let resp = build_error_response(
                MSG_CREATE_PERMISSION_ERROR,
                tx,
                403,
                "Peer Not Admitted For Session",
                None,
                None,
            );
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
    }
    {
        let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        let exp = Instant::now() + PERMISSION_LIFETIME;
        for peer in &attrs.peer_addrs {
            g.permissions.insert(peer.ip(), exp);
        }
    }
    let key = long_term_key(
        &grant.username,
        TURN_REALM,
        &turn.derive_credential(&grant.username),
    );
    let resp = StunBuilder::new(MSG_CREATE_PERMISSION_SUCCESS, tx).finish_signed(&key);
    let _ = main_socket.send_to(&resp, source).await;
}

async fn handle_channel_bind(
    main_socket: &Arc<UdpSocket>,
    turn: &Arc<TurnService>,
    packet: &[u8],
    tx: [u8; 12],
    attrs: &ParsedAttrs<'_>,
    source: SocketAddr,
) {
    let grant = match turn.verify_session_and_integrity(packet, attrs, source, false) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_CHANNEL_BIND_ERROR,
                tx,
                code,
                if code == 438 {
                    "Stale Nonce"
                } else {
                    "Unauthorized"
                },
                Some(TURN_REALM),
                Some(&nonce),
            );
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
    };
    let Some(alloc) = turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .get(&source)
        .cloned()
    else {
        let resp = build_error_response(
            MSG_CHANNEL_BIND_ERROR,
            tx,
            437,
            "Allocation Mismatch",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    let wrong_owner = {
        let g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        g.grant.username != grant.username
    };
    if wrong_owner {
        let resp = build_error_response(
            MSG_CHANNEL_BIND_ERROR,
            tx,
            441,
            "Wrong Credentials",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    let (Some(channel), Some(peer)) = (attrs.channel_number, attrs.peer_addrs.first().copied())
    else {
        let resp = build_error_response(MSG_CHANNEL_BIND_ERROR, tx, 400, "Bad Request", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    if !(0x4000..=0x7FFF).contains(&channel) {
        let resp = build_error_response(
            MSG_CHANNEL_BIND_ERROR,
            tx,
            400,
            "Invalid Channel Number",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    if !turn.is_peer_admitted(&grant, peer) {
        let resp = build_error_response(
            MSG_CHANNEL_BIND_ERROR,
            tx,
            403,
            "Peer Not Admitted For Session",
            None,
            None,
        );
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }
    {
        let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        g.permissions.insert(peer.ip(), now + PERMISSION_LIFETIME);
        g.channels.insert(channel, (peer, now + CHANNEL_LIFETIME));
        g.peer_channels.insert(peer, channel);
    }
    let key = long_term_key(
        &grant.username,
        TURN_REALM,
        &turn.derive_credential(&grant.username),
    );
    let resp = StunBuilder::new(MSG_CHANNEL_BIND_SUCCESS, tx).finish_signed(&key);
    let _ = main_socket.send_to(&resp, source).await;
}

async fn handle_send_indication(
    turn: &Arc<TurnService>,
    attrs: &ParsedAttrs<'_>,
    source: SocketAddr,
) {
    let (Some(peer), Some(data)) = (attrs.peer_addrs.first().copied(), attrs.data) else {
        return;
    };
    let Some(alloc) = turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .get(&source)
        .cloned()
    else {
        return;
    };
    let (relay_socket, grant_snapshot) = {
        let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if g.expires_at <= now {
            return;
        }
        g.permissions.retain(|_, exp| *exp > now);
        if !g.permissions.contains_key(&peer.ip()) {
            return;
        }
        (Arc::clone(&g.relay_socket), g.grant.clone())
    };
    match turn.authorize_forwarding(&grant_snapshot, peer) {
        Ok(true) => {}
        Ok(false) => return,
        Err(()) => {
            turn.remove_allocation(source);
            return;
        }
    }
    let realm_id = &grant_snapshot.realm_id;
    turn.meter
        .record(realm_id, TURN_SCOPE, Direction::In, data.len());
    if relay_socket.send_to(data, peer).await.is_ok() {
        turn.meter
            .record(realm_id, TURN_SCOPE, Direction::Out, data.len());
    }
}

async fn handle_channel_data(
    turn: &Arc<TurnService>,
    source: SocketAddr,
    channel: u16,
    data: &[u8],
) {
    let Some(alloc) = turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .get(&source)
        .cloned()
    else {
        return;
    };
    let (relay_socket, peer, grant_snapshot) = {
        let g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if g.expires_at <= now {
            return;
        }
        let Some((peer, exp)) = g.channels.get(&channel) else {
            return;
        };
        if *exp <= now {
            return;
        }
        (Arc::clone(&g.relay_socket), *peer, g.grant.clone())
    };
    match turn.authorize_forwarding(&grant_snapshot, peer) {
        Ok(true) => {}
        Ok(false) => return,
        Err(()) => {
            turn.remove_allocation(source);
            return;
        }
    }
    let realm_id = &grant_snapshot.realm_id;
    turn.meter
        .record(realm_id, TURN_SCOPE, Direction::In, data.len());
    if relay_socket.send_to(data, peer).await.is_ok() {
        turn.meter
            .record(realm_id, TURN_SCOPE, Direction::Out, data.len());
    }
}

// ---------------------------------------------------------------------------
// Shared RFC 8489 / 8656 wire codecs (also reused by kernel turn_client.rs)
// ---------------------------------------------------------------------------

pub struct ParsedAttrs<'a> {
    pub username: Option<&'a str>,
    pub realm: Option<&'a str>,
    pub nonce: Option<&'a str>,
    pub message_integrity: Option<(usize, &'a [u8])>,
    pub lifetime: Option<u32>,
    pub requested_transport: Option<u8>,
    pub channel_number: Option<u16>,
    pub peer_addrs: Vec<SocketAddr>,
    pub relayed_addr: Option<SocketAddr>,
    pub mapped_addr: Option<SocketAddr>,
    pub data: Option<&'a [u8]>,
    pub error_code: Option<u16>,
}

pub fn parse_stun_header(packet: &[u8]) -> Option<(u16, [u8; 12], &[u8])> {
    if packet.len() < HEADER_BYTES || (packet[0] & 0xc0) != 0 || packet[4..8] != MAGIC_COOKIE {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    if HEADER_BYTES + len != packet.len() || len % 4 != 0 {
        return None;
    }
    let kind = u16::from_be_bytes([packet[0], packet[1]]);
    let tx: [u8; 12] = packet[8..20].try_into().ok()?;
    Some((kind, tx, &packet[HEADER_BYTES..]))
}

pub fn parse_attrs<'a>(body: &'a [u8], tx: &[u8; 12]) -> ParsedAttrs<'a> {
    let mut out = ParsedAttrs {
        username: None,
        realm: None,
        nonce: None,
        message_integrity: None,
        lifetime: None,
        requested_transport: None,
        channel_number: None,
        peer_addrs: Vec::new(),
        relayed_addr: None,
        mapped_addr: None,
        data: None,
        error_code: None,
    };
    let mut cursor = 0usize;
    while cursor + 4 <= body.len() {
        let attr_type = u16::from_be_bytes([body[cursor], body[cursor + 1]]);
        let attr_len = usize::from(u16::from_be_bytes([body[cursor + 2], body[cursor + 3]]));
        let value_start = cursor + 4;
        let value_end = value_start + attr_len;
        if value_end > body.len() {
            break;
        }
        let val = &body[value_start..value_end];
        match attr_type {
            ATTR_USERNAME => out.username = std::str::from_utf8(val).ok(),
            ATTR_REALM => out.realm = std::str::from_utf8(val).ok(),
            ATTR_NONCE => out.nonce = std::str::from_utf8(val).ok(),
            ATTR_MESSAGE_INTEGRITY if val.len() == 20 => {
                out.message_integrity = Some((HEADER_BYTES + cursor, val));
            }
            ATTR_LIFETIME if val.len() == 4 => {
                out.lifetime = Some(u32::from_be_bytes([val[0], val[1], val[2], val[3]]));
            }
            ATTR_REQUESTED_TRANSPORT if val.len() == 4 => {
                out.requested_transport = Some(val[0]);
            }
            ATTR_CHANNEL_NUMBER if val.len() == 4 => {
                out.channel_number = Some(u16::from_be_bytes([val[0], val[1]]));
            }
            ATTR_XOR_PEER_ADDRESS => {
                if let Some(addr) = decode_xor_addr(val, tx) {
                    out.peer_addrs.push(addr);
                }
            }
            ATTR_XOR_RELAYED_ADDRESS => {
                out.relayed_addr = decode_xor_addr(val, tx);
            }
            ATTR_XOR_MAPPED_ADDRESS => {
                out.mapped_addr = decode_xor_addr(val, tx);
            }
            ATTR_DATA => out.data = Some(val),
            ATTR_ERROR_CODE if val.len() >= 4 => {
                let class = u16::from(val[2] & 0x07);
                let number = u16::from(val[3]);
                out.error_code = Some(class * 100 + number);
            }
            _ => {}
        }
        cursor = value_start + attr_len.next_multiple_of(4);
    }
    out
}

pub struct StunBuilder {
    buf: Vec<u8>,
    tx: [u8; 12],
}

impl StunBuilder {
    pub fn new(msg_type: u16, tx: [u8; 12]) -> Self {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(&msg_type.to_be_bytes());
        buf.extend_from_slice(&0_u16.to_be_bytes());
        buf.extend_from_slice(&MAGIC_COOKIE);
        buf.extend_from_slice(&tx);
        Self { buf, tx }
    }

    pub fn add_attr(&mut self, attr_type: u16, value: &[u8]) {
        self.buf.extend_from_slice(&attr_type.to_be_bytes());
        self.buf
            .extend_from_slice(&(value.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(value);
        let pad = (4 - (value.len() % 4)) % 4;
        for _ in 0..pad {
            self.buf.push(0);
        }
    }

    pub fn add_u32(&mut self, attr_type: u16, value: u32) {
        self.add_attr(attr_type, &value.to_be_bytes());
    }

    pub fn add_xor_addr(&mut self, attr_type: u16, addr: SocketAddr) {
        let encoded = encode_xor_addr(addr, &self.tx);
        self.add_attr(attr_type, &encoded);
    }

    pub fn finish(mut self) -> Vec<u8> {
        let body_len = (self.buf.len() - HEADER_BYTES) as u16;
        self.buf[2..4].copy_from_slice(&body_len.to_be_bytes());
        self.buf
    }

    pub fn finish_signed(mut self, key: &[u8; 16]) -> Vec<u8> {
        // Length field during HMAC calculation includes MESSAGE-INTEGRITY (24 bytes)
        let body_len_with_mi = (self.buf.len() - HEADER_BYTES + 24) as u16;
        self.buf[2..4].copy_from_slice(&body_len_with_mi.to_be_bytes());
        let mut mac = HmacSha1::new_from_slice(key).expect("HMAC-SHA1 key");
        mac.update(&self.buf);
        let digest = mac.finalize().into_bytes();
        self.add_attr(ATTR_MESSAGE_INTEGRITY, &digest);
        self.finish()
    }
}

pub fn build_channel_data(channel: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&channel.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn build_data_indication(peer: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut tx = [0_u8; 12];
    fill_random(&mut tx);
    let mut b = StunBuilder::new(MSG_DATA_INDICATION, tx);
    b.add_xor_addr(ATTR_XOR_PEER_ADDRESS, peer);
    b.add_attr(ATTR_DATA, payload);
    b.finish()
}

pub fn build_send_indication(peer: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut tx = [0_u8; 12];
    fill_random(&mut tx);
    let mut b = StunBuilder::new(MSG_SEND_INDICATION, tx);
    b.add_xor_addr(ATTR_XOR_PEER_ADDRESS, peer);
    b.add_attr(ATTR_DATA, payload);
    b.finish()
}

fn build_allocate_success(
    tx: [u8; 12],
    relayed: SocketAddr,
    mapped: SocketAddr,
    lifetime: u32,
    key: &[u8; 16],
) -> Vec<u8> {
    let mut b = StunBuilder::new(MSG_ALLOCATE_SUCCESS, tx);
    b.add_xor_addr(ATTR_XOR_RELAYED_ADDRESS, relayed);
    b.add_u32(ATTR_LIFETIME, lifetime);
    b.add_xor_addr(ATTR_XOR_MAPPED_ADDRESS, mapped);
    b.finish_signed(key)
}

fn build_error_response(
    msg_type: u16,
    tx: [u8; 12],
    code: u16,
    reason: &str,
    realm: Option<&str>,
    nonce: Option<&str>,
) -> Vec<u8> {
    let mut b = StunBuilder::new(msg_type, tx);
    let mut err_val = Vec::with_capacity(4 + reason.len());
    err_val.push(0);
    err_val.push(0);
    err_val.push((code / 100) as u8);
    err_val.push((code % 100) as u8);
    err_val.extend_from_slice(reason.as_bytes());
    b.add_attr(ATTR_ERROR_CODE, &err_val);
    if let Some(r) = realm {
        b.add_attr(ATTR_REALM, r.as_bytes());
    }
    if let Some(n) = nonce {
        b.add_attr(ATTR_NONCE, n.as_bytes());
    }
    b.finish()
}

pub fn encode_xor_addr(addr: SocketAddr, tx: &[u8; 12]) -> Vec<u8> {
    let port = addr.port() ^ u16::from_be_bytes([MAGIC_COOKIE[0], MAGIC_COOKIE[1]]);
    let mut v = vec![0, 0];
    v.extend_from_slice(&port.to_be_bytes());
    match addr.ip() {
        IpAddr::V4(ip) => {
            v[1] = FAMILY_V4;
            for (k, o) in MAGIC_COOKIE.iter().zip(ip.octets()) {
                v.push(k ^ o);
            }
        }
        IpAddr::V6(ip) => {
            v[1] = FAMILY_V6;
            for (k, o) in MAGIC_COOKIE.iter().chain(tx.iter()).zip(ip.octets()) {
                v.push(k ^ o);
            }
        }
    }
    v
}

pub fn decode_xor_addr(val: &[u8], tx: &[u8; 12]) -> Option<SocketAddr> {
    if val.len() < 8 {
        return None;
    }
    let port = u16::from_be_bytes([val[2], val[3]])
        ^ u16::from_be_bytes([MAGIC_COOKIE[0], MAGIC_COOKIE[1]]);
    let ip = match (val[1], val.len()) {
        (FAMILY_V4, 8) => {
            let mut oct = [0_u8; 4];
            for i in 0..4 {
                oct[i] = val[4 + i] ^ MAGIC_COOKIE[i];
            }
            IpAddr::V4(Ipv4Addr::from(oct))
        }
        (FAMILY_V6, 20) => {
            let mut oct = [0_u8; 16];
            for (i, k) in MAGIC_COOKIE.iter().chain(tx.iter()).enumerate() {
                oct[i] = val[4 + i] ^ *k;
            }
            IpAddr::V6(std::net::Ipv6Addr::from(oct))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

pub fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    let input = format!("{username}:{realm}:{password}");
    md5_digest(input.as_bytes())
}

fn verify_message_integrity(
    packet: &[u8],
    mi_offset: usize,
    mi_value: &[u8],
    key: &[u8; 16],
) -> bool {
    if mi_offset < HEADER_BYTES || mi_offset + 24 > packet.len() {
        return false;
    }
    let mut prefix = packet[..mi_offset].to_vec();
    let adjusted_len = (mi_offset - HEADER_BYTES + 24) as u16;
    prefix[2..4].copy_from_slice(&adjusted_len.to_be_bytes());
    let mut mac = HmacSha1::new_from_slice(key).expect("HMAC-SHA1 key");
    mac.update(&prefix);
    mac.verify_slice(mi_value).is_ok()
}

fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..=127).contains(&b))
        }
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unicast_link_local() || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

fn is_routable_peer_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return allow_loopback;
            }
            !v4.is_unspecified() && !v4.is_broadcast() && !v4.is_multicast() && !v4.is_link_local()
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return allow_loopback;
            }
            !v6.is_unspecified() && !v6.is_multicast() && !v6.is_unicast_link_local()
        }
    }
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn unix_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Pure-Rust RFC 1321 MD5 solely for RFC 8489 §15.4 STUN/TURN long-term credential keys.
pub fn md5_digest(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let (chunks, _) = msg.as_chunks::<64>();
    for chunk in chunks {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc1321_vectors() {
        let hex = |b: [u8; 16]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(md5_digest(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(md5_digest(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(md5_digest(b"user:chariox:pass")),
            hex(md5_digest(b"user:chariox:pass"))
        );
    }

    async fn allocate_for(
        client: &UdpSocket,
        server_addr: SocketAddr,
        user: &str,
        pass: &str,
    ) -> (SocketAddr, String, [u8; 16]) {
        let key = long_term_key(user, TURN_REALM, pass);
        let mut buf = [0_u8; 1024];
        let tx1: [u8; 12] = *b"alloc-tx-001";
        let mut req1 = StunBuilder::new(MSG_ALLOCATE_REQUEST, tx1);
        req1.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        client.send_to(&req1.finish(), server_addr).await.unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_ALLOCATE_ERROR);
        let a1 = parse_attrs(body, &tx1);
        assert_eq!(a1.error_code, Some(401));
        let nonce = a1.nonce.unwrap().to_string();

        let tx2: [u8; 12] = *b"alloc-tx-002";
        let mut req2 = StunBuilder::new(MSG_ALLOCATE_REQUEST, tx2);
        req2.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        req2.add_attr(ATTR_USERNAME, user.as_bytes());
        req2.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req2.add_attr(ATTR_NONCE, nonce.as_bytes());
        client
            .send_to(&req2.finish_signed(&key), server_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_ALLOCATE_SUCCESS);
        let a2 = parse_attrs(body, &tx2);
        (a2.relayed_addr.unwrap(), nonce, key)
    }

    #[tokio::test]
    async fn turn_auth_peer_admission_relay_and_metering() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let meter = UsageMeter::default();
        let revocations = RelayRevocationRegistry::new();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (51000, 51199),
                allow_loopback_peers: true,
            },
            meter.clone(),
            revocations.clone(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));

        // Admit daemon + client in realm-a
        let exp = unix_epoch_ms() + 60_000;
        let ws_daemon: SocketAddr = "127.0.0.1:41001".parse().unwrap();
        let ws_client: SocketAddr = "127.0.0.1:41002".parse().unwrap();
        let daemon_ice = turn.admit_session(
            "realm-a",
            Some("k1"),
            ws_daemon,
            "k1",
            Some("acct-a".into()),
            None,
            exp,
            true,
        );
        let d_srv = daemon_ice.iter().find(|s| s.username.is_some()).unwrap();
        let d_user = d_srv.username.as_deref().unwrap();
        let d_pass = d_srv.credential.as_deref().unwrap();
        let ice = turn.admit_session(
            "realm-a",
            Some("k1"),
            ws_client,
            "browser-1",
            Some("acct-a".into()),
            Some("tok-1".into()),
            exp,
            false,
        );
        let turn_srv = ice.iter().find(|s| s.username.is_some()).unwrap();
        let user = turn_srv.username.as_deref().unwrap();
        let pass = turn_srv.credential.as_deref().unwrap();

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let mut buf = [0_u8; 1024];

        // Authenticate daemon's exact direct UDP endpoint via TURN Allocate
        let _ = allocate_for(&peer, server_addr, d_user, d_pass).await;

        // 1 & 2. Unauthenticated -> 401 + nonce, then authenticated Allocate -> 200
        let (relay_addr, nonce, key) = allocate_for(&client, server_addr, user, pass).await;

        // 3. Unadmitted peer IP -> CreatePermission refused with 403
        let tx3: [u8; 12] = *b"perm-bad-003";
        let mut req3 = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx3);
        req3.add_xor_addr(ATTR_XOR_PEER_ADDRESS, "203.0.113.99:9999".parse().unwrap());
        req3.add_attr(ATTR_USERNAME, user.as_bytes());
        req3.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req3.add_attr(ATTR_NONCE, nonce.as_bytes());
        client
            .send_to(&req3.finish_signed(&key), server_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_CREATE_PERMISSION_ERROR);
        assert_eq!(parse_attrs(body, &tx3).error_code, Some(403));

        // 4. Admitted peer -> ChannelBind succeeds & relays ChannelData bidirectionally + meters bytes!
        let tx4: [u8; 12] = *b"bind-ok-0004";
        let mut req4 = StunBuilder::new(MSG_CHANNEL_BIND_REQUEST, tx4);
        req4.add_attr(ATTR_CHANNEL_NUMBER, &[0x40, 0x00, 0, 0]);
        req4.add_xor_addr(ATTR_XOR_PEER_ADDRESS, peer_addr);
        req4.add_attr(ATTR_USERNAME, user.as_bytes());
        req4.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req4.add_attr(ATTR_NONCE, nonce.as_bytes());
        client
            .send_to(&req4.finish_signed(&key), server_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, _) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_CHANNEL_BIND_SUCCESS);

        // Client -> TURN -> Peer via ChannelData
        client
            .send_to(
                &build_channel_data(0x4000, b"opaque-dtls-hello"),
                server_addr,
            )
            .await
            .unwrap();
        let (n, from) = peer.recv_from(&mut buf).await.unwrap();
        assert_eq!(from, relay_addr);
        assert_eq!(&buf[..n], b"opaque-dtls-hello");

        // Peer -> TURN -> Client via ChannelData
        peer.send_to(b"opaque-dtls-reply", relay_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 0x4000);
        assert_eq!(&buf[4..n], b"opaque-dtls-reply");

        // Metering check: both directions counted under ("realm-a", "turn")
        let snap = meter.snapshot();
        let counters = snap
            .get(&("realm-a".to_string(), TURN_SCOPE.to_string()))
            .unwrap();
        assert_eq!(
            counters.bytes_in,
            (b"opaque-dtls-hello".len() + b"opaque-dtls-reply".len()) as u64
        );
        assert_eq!(
            counters.bytes_out,
            (b"opaque-dtls-hello".len() + b"opaque-dtls-reply".len()) as u64
        );
        assert_eq!(counters.frames_in, 2);
        assert_eq!(counters.frames_out, 2);

        // 5. Revoked token -> Refresh rejected with 401 AND established forwarding stops in BOTH directions
        revocations.revoke_token_id("tok-1", unix_epoch_ms() + 60_000);
        // Outbound ChannelData must be dropped immediately
        client
            .send_to(
                &build_channel_data(0x4000, b"after-revoke-out"),
                server_addr,
            )
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), peer.recv_from(&mut buf))
                .await
                .is_err()
        );
        // Inbound Peer -> Client must also be dropped immediately
        peer.send_to(b"after-revoke-in", relay_addr).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), client.recv_from(&mut buf))
                .await
                .is_err()
        );
        // Refresh rejected with 401
        let tx5: [u8; 12] = *b"ref-rev-0005";
        let mut req5 = StunBuilder::new(MSG_REFRESH_REQUEST, tx5);
        req5.add_u32(ATTR_LIFETIME, 300);
        req5.add_attr(ATTR_USERNAME, user.as_bytes());
        req5.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req5.add_attr(ATTR_NONCE, nonce.as_bytes());
        client
            .send_to(&req5.finish_signed(&key), server_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_REFRESH_ERROR);
        assert_eq!(parse_attrs(body, &tx5).error_code, Some(401));

        task.abort();
    }

    #[tokio::test]
    async fn turn_account_revocation_stops_forwarding_in_both_directions() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let meter = UsageMeter::default();
        let revocations = RelayRevocationRegistry::new();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (51200, 51399),
                allow_loopback_peers: true,
            },
            meter,
            revocations.clone(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));

        let exp = unix_epoch_ms() + 60_000;
        let daemon_ice = turn.admit_session(
            "realm-a",
            Some("k1"),
            "127.0.0.1:42001".parse().unwrap(),
            "k1",
            Some("acct-1".into()),
            None,
            exp,
            true,
        );
        let d_srv = daemon_ice.iter().find(|s| s.username.is_some()).unwrap();
        let ice = turn.admit_session(
            "realm-a",
            Some("k1"),
            "127.0.0.1:42002".parse().unwrap(),
            "user-1",
            Some("acct-1".into()),
            Some("tok-acct".into()),
            exp,
            false,
        );
        let turn_srv = ice.iter().find(|s| s.username.is_some()).unwrap();
        let user = turn_srv.username.as_deref().unwrap();
        let pass = turn_srv.credential.as_deref().unwrap();

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let mut buf = [0_u8; 1024];

        let _ = allocate_for(
            &peer,
            server_addr,
            d_srv.username.as_deref().unwrap(),
            d_srv.credential.as_deref().unwrap(),
        )
        .await;
        let (relay_addr, nonce, key) = allocate_for(&client, server_addr, user, pass).await;
        let tx: [u8; 12] = *b"bind-acct-01";
        let mut req = StunBuilder::new(MSG_CHANNEL_BIND_REQUEST, tx);
        req.add_attr(ATTR_CHANNEL_NUMBER, &[0x40, 0x01, 0, 0]);
        req.add_xor_addr(ATTR_XOR_PEER_ADDRESS, peer_addr);
        req.add_attr(ATTR_USERNAME, user.as_bytes());
        req.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req.add_attr(ATTR_NONCE, nonce.as_bytes());
        client
            .send_to(&req.finish_signed(&key), server_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            parse_stun_header(&buf[..n]).unwrap().0,
            MSG_CHANNEL_BIND_SUCCESS
        );

        // Sanity: works before account revocation
        client
            .send_to(&build_channel_data(0x4001, b"ok-before"), server_addr)
            .await
            .unwrap();
        let (n, _) = peer.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"ok-before");

        // Account-level revocation stops inbound AND outbound traffic + rejects Refresh
        revocations.revoke_account("acct-1", unix_epoch_ms() + 60_000);
        peer.send_to(b"blocked-inbound", relay_addr).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), client.recv_from(&mut buf))
                .await
                .is_err()
        );
        client
            .send_to(
                &build_channel_data(0x4001, b"blocked-outbound"),
                server_addr,
            )
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), peer.recv_from(&mut buf))
                .await
                .is_err()
        );

        let tx_ref: [u8; 12] = *b"ref-acct-002";
        let mut req_ref = StunBuilder::new(MSG_REFRESH_REQUEST, tx_ref);
        req_ref.add_u32(ATTR_LIFETIME, 300);
        req_ref.add_attr(ATTR_USERNAME, user.as_bytes());
        req_ref.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_ref.add_attr(ATTR_NONCE, nonce.as_bytes());
        client
            .send_to(&req_ref.finish_signed(&key), server_addr)
            .await
            .unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_REFRESH_ERROR);
        assert_eq!(parse_attrs(body, &tx_ref).error_code, Some(401));

        task.abort();
    }

    #[tokio::test]
    async fn turn_isolates_two_realms_sharing_relay_ip_and_stops_on_peer_disconnect() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (51400, 51599),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let exp = unix_epoch_ms() + 60_000;

        let ws_a_daemon: SocketAddr = "127.0.0.1:43001".parse().unwrap();
        let ws_a_client: SocketAddr = "127.0.0.1:43002".parse().unwrap();
        let ws_b_daemon: SocketAddr = "127.0.0.1:43003".parse().unwrap();
        let ice_a_d = turn.admit_session(
            "realm-a",
            Some("ka"),
            ws_a_daemon,
            "ka",
            Some("acct-a".into()),
            None,
            exp,
            true,
        );
        let ice_a_c = turn.admit_session(
            "realm-a",
            Some("ka"),
            ws_a_client,
            "ca",
            Some("acct-a".into()),
            None,
            exp,
            false,
        );
        let ice_b_d = turn.admit_session(
            "realm-b",
            Some("kb"),
            ws_b_daemon,
            "kb",
            Some("acct-b".into()),
            None,
            exp,
            true,
        );

        let creds = |ice: &[RelayIceServer]| {
            let s = ice.iter().find(|x| x.username.is_some()).unwrap();
            (s.username.clone().unwrap(), s.credential.clone().unwrap())
        };
        let (u_ad, p_ad) = creds(&ice_a_d);
        let (u_ac, p_ac) = creds(&ice_a_c);
        let (u_bd, p_bd) = creds(&ice_b_d);

        let sock_ad = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_ac = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_bd = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let (relay_ad, nonce_ad, key_ad) = allocate_for(&sock_ad, server_addr, &u_ad, &p_ad).await;
        let (relay_ac, nonce_ac, key_ac) = allocate_for(&sock_ac, server_addr, &u_ac, &p_ac).await;
        let (relay_bd, _nonce_bd, _key_bd) =
            allocate_for(&sock_bd, server_addr, &u_bd, &p_bd).await;

        // All three allocations share the same relay IP 127.0.0.1!
        assert_eq!(relay_ac.ip(), relay_bd.ip());
        assert_eq!(relay_ad.ip(), relay_bd.ip());
        let mut buf = [0_u8; 1024];

        // Client A installs port-0 CreatePermission for the shared relay IP (succeeds for realm-a daemon).
        let tx_p: [u8; 12] = *b"perm-sh-0001";
        let mut req_p = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx_p);
        req_p.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(relay_ad.ip(), 0));
        req_p.add_attr(ATTR_USERNAME, u_ac.as_bytes());
        req_p.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_p.add_attr(ATTR_NONCE, nonce_ac.as_bytes());
        sock_ac
            .send_to(&req_p.finish_signed(&key_ac), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_ac.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            parse_stun_header(&buf[..n]).unwrap().0,
            MSG_CREATE_PERMISSION_SUCCESS
        );

        // Daemon A also permits Client A
        let tx_pd: [u8; 12] = *b"perm-ad-0001";
        let mut req_pd = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx_pd);
        req_pd.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(relay_ac.ip(), 0));
        req_pd.add_attr(ATTR_USERNAME, u_ad.as_bytes());
        req_pd.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_pd.add_attr(ATTR_NONCE, nonce_ad.as_bytes());
        sock_ad
            .send_to(&req_pd.finish_signed(&key_ad), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_ad.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            parse_stun_header(&buf[..n]).unwrap().0,
            MSG_CREATE_PERMISSION_SUCCESS
        );

        // Cross-realm ChannelBind from Client A to Realm B's relayed port MUST be refused (403)
        let tx_cb: [u8; 12] = *b"bind-xb-0001";
        let mut req_cb = StunBuilder::new(MSG_CHANNEL_BIND_REQUEST, tx_cb);
        req_cb.add_attr(ATTR_CHANNEL_NUMBER, &[0x40, 0x05, 0, 0]);
        req_cb.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_bd);
        req_cb.add_attr(ATTR_USERNAME, u_ac.as_bytes());
        req_cb.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_cb.add_attr(ATTR_NONCE, nonce_ac.as_bytes());
        sock_ac
            .send_to(&req_cb.finish_signed(&key_ac), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_ac.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_CHANNEL_BIND_ERROR);
        assert_eq!(parse_attrs(body, &tx_cb).error_code, Some(403));

        // Cross-realm SendIndication from Client A to Realm B's relayed port MUST be dropped even though relay IP is permitted!
        let mut send_b = StunBuilder::new(MSG_SEND_INDICATION, *b"send-xb-0001");
        send_b.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_bd);
        send_b.add_attr(ATTR_DATA, b"cross-realm-leak");
        sock_ac
            .send_to(&send_b.finish(), server_addr)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), sock_bd.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Same-realm SendIndication Client A -> Daemon A succeeds
        let mut send_a = StunBuilder::new(MSG_SEND_INDICATION, *b"send-xa-0001");
        send_a.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_ad);
        send_a.add_attr(ATTR_DATA, b"same-realm-ok");
        sock_ac
            .send_to(&send_a.finish(), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_ad.recv_from(&mut buf).await.unwrap();
        let (kind, tx_in, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_DATA_INDICATION);
        assert_eq!(parse_attrs(body, &tx_in).data, Some(&b"same-realm-ok"[..]));

        // Disconnect Daemon A -> forwarding stops immediately!
        turn.remove_connection(ws_a_daemon);
        let mut send_after = StunBuilder::new(MSG_SEND_INDICATION, *b"send-dc-0001");
        send_after.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_ad);
        send_after.add_attr(ATTR_DATA, b"after-disconnect");
        sock_ac
            .send_to(&send_after.finish(), server_addr)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), sock_ad.recv_from(&mut buf))
                .await
                .is_err()
        );

        task.abort();
    }

    #[tokio::test]
    async fn turn_default_wildcard_listener_advertises_usable_address() {
        let server_sock = UdpSocket::bind("0.0.0.0:0").await.unwrap();
        let port = server_sock.local_addr().unwrap().port();
        let turn = TurnService::new(
            TurnConfig {
                public_host: None,
                stun_port: port,
                bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                external_ip: None,
                port_range: (51600, 51799),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let exp = unix_epoch_ms() + 60_000;
        let ice = turn.admit_session(
            "realm-w",
            Some("kw"),
            "127.0.0.1:44001".parse().unwrap(),
            "cw",
            Some("acct-w".into()),
            None,
            exp,
            false,
        );
        let turn_srv = ice
            .iter()
            .find(|s| s.username.is_some())
            .expect("TURN ICE server advertised");
        let user = turn_srv.username.as_deref().unwrap();
        let pass = turn_srv.credential.as_deref().unwrap();

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_connect = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let (relay_addr, _, _) = allocate_for(&client, server_connect, user, pass).await;
        assert!(
            !relay_addr.ip().is_unspecified(),
            "wildcard TURN listener must never advertise 0.0.0.0: got {relay_addr}"
        );
        assert_ne!(relay_addr.port(), 0);
        task.abort();
    }

    #[tokio::test]
    async fn turn_isolates_distinct_direct_peers_sharing_one_nat_ip() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (51800, 51999),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let exp = unix_epoch_ms() + 60_000;

        let ice_da = turn.admit_session(
            "realm-a",
            Some("ka"),
            "127.0.0.1:45001".parse().unwrap(),
            "ka",
            Some("acct-a".into()),
            None,
            exp,
            true,
        );
        let ice_ca = turn.admit_session(
            "realm-a",
            Some("ka"),
            "127.0.0.1:45002".parse().unwrap(),
            "ca",
            Some("acct-a".into()),
            None,
            exp,
            false,
        );
        let ice_db = turn.admit_session(
            "realm-b",
            Some("kb"),
            "127.0.0.1:45003".parse().unwrap(),
            "kb",
            Some("acct-b".into()),
            None,
            exp,
            true,
        );
        let creds = |ice: &[RelayIceServer]| {
            let s = ice.iter().find(|x| x.username.is_some()).unwrap();
            (s.username.clone().unwrap(), s.credential.clone().unwrap())
        };
        let (u_da, p_da) = creds(&ice_da);
        let (u_ca, p_ca) = creds(&ice_ca);
        let (u_db, p_db) = creds(&ice_db);

        // Both direct peers + an unauthenticated bystander share the EXACT same IP (127.0.0.1)
        let sock_da = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_ca = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_db = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let bystander = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let da_direct = sock_da.local_addr().unwrap();
        let db_direct = sock_db.local_addr().unwrap();
        let bystander_addr = bystander.local_addr().unwrap();

        let _ = allocate_for(&sock_da, server_addr, &u_da, &p_da).await;
        let _ = allocate_for(&sock_db, server_addr, &u_db, &p_db).await;
        let (relay_ca, nonce_ca, key_ca) = allocate_for(&sock_ca, server_addr, &u_ca, &p_ca).await;
        let mut buf = [0_u8; 1024];

        // Client A installs port-0 CreatePermission for the shared NAT IP
        let tx_p: [u8; 12] = *b"perm-nat-001";
        let mut req_p = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx_p);
        req_p.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(da_direct.ip(), 0));
        req_p.add_attr(ATTR_USERNAME, u_ca.as_bytes());
        req_p.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_p.add_attr(ATTR_NONCE, nonce_ca.as_bytes());
        sock_ca
            .send_to(&req_p.finish_signed(&key_ca), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_ca.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            parse_stun_header(&buf[..n]).unwrap().0,
            MSG_CREATE_PERMISSION_SUCCESS
        );

        // Outbound SendIndication to Daemon B's direct port on the SAME NAT IP -> DROPPED
        let mut send_b = StunBuilder::new(MSG_SEND_INDICATION, *b"snd-natb-001");
        send_b.add_xor_addr(ATTR_XOR_PEER_ADDRESS, db_direct);
        send_b.add_attr(ATTR_DATA, b"leak-to-db");
        sock_ca
            .send_to(&send_b.finish(), server_addr)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), sock_db.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Outbound SendIndication to unauthenticated bystander port on SAME NAT IP -> DROPPED
        let mut send_by = StunBuilder::new(MSG_SEND_INDICATION, *b"snd-by-00001");
        send_by.add_xor_addr(ATTR_XOR_PEER_ADDRESS, bystander_addr);
        send_by.add_attr(ATTR_DATA, b"leak-to-bystander");
        sock_ca
            .send_to(&send_by.finish(), server_addr)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), bystander.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Inbound packet from Daemon B's direct port or bystander to Client A's relay port -> DROPPED
        sock_db.send_to(b"spoof-from-db", relay_ca).await.unwrap();
        bystander
            .send_to(b"spoof-from-bystander", relay_ca)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), sock_ca.recv_from(&mut buf))
                .await
                .is_err()
        );

        // Outbound & inbound with Daemon A's exact authenticated direct port -> SUCCEEDS
        let mut send_a = StunBuilder::new(MSG_SEND_INDICATION, *b"snd-nata-001");
        send_a.add_xor_addr(ATTR_XOR_PEER_ADDRESS, da_direct);
        send_a.add_attr(ATTR_DATA, b"exact-match-out");
        sock_ca
            .send_to(&send_a.finish(), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_da.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"exact-match-out");

        sock_da.send_to(b"exact-match-in", relay_ca).await.unwrap();
        let (n, _) = sock_ca.recv_from(&mut buf).await.unwrap();
        let (kind, tx_in, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_DATA_INDICATION);
        assert_eq!(parse_attrs(body, &tx_in).data, Some(&b"exact-match-in"[..]));

        task.abort();
    }

    #[tokio::test]
    async fn turn_forwarding_stays_live_across_authorized_renewal_past_initial_expiry() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (52000, 52199),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));

        // Short initial expiry (~600ms) for both daemon and client
        let short_exp = unix_epoch_ms() + 600;
        let ws_d: SocketAddr = "127.0.0.1:46001".parse().unwrap();
        let ws_c: SocketAddr = "127.0.0.1:46002".parse().unwrap();
        let ice_d = turn.admit_session(
            "realm-r",
            Some("kr"),
            ws_d,
            "kr",
            Some("acct-r".into()),
            Some("tok-d1".into()),
            short_exp,
            true,
        );
        let ice_c = turn.admit_session(
            "realm-r",
            Some("kr"),
            ws_c,
            "cr",
            Some("acct-r".into()),
            Some("tok-c1".into()),
            short_exp,
            false,
        );
        let creds = |ice: &[RelayIceServer]| {
            let s = ice.iter().find(|x| x.username.is_some()).unwrap();
            (s.username.clone().unwrap(), s.credential.clone().unwrap())
        };
        let (u_d, p_d) = creds(&ice_d);
        let (u_c, p_c) = creds(&ice_c);

        let sock_d = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (relay_d, nonce_d, key_d) = allocate_for(&sock_d, server_addr, &u_d, &p_d).await;
        let (relay_c, nonce_c, key_c) = allocate_for(&sock_c, server_addr, &u_c, &p_c).await;
        let mut buf = [0_u8; 1024];

        // Install mutual permissions
        for (sock, target_ip, user, nonce, key, tx) in [
            (
                &sock_c,
                relay_d.ip(),
                &u_c,
                &nonce_c,
                &key_c,
                *b"perm-rnw-001",
            ),
            (
                &sock_d,
                relay_c.ip(),
                &u_d,
                &nonce_d,
                &key_d,
                *b"perm-rnw-002",
            ),
        ] {
            let mut req = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx);
            req.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(target_ip, 0));
            req.add_attr(ATTR_USERNAME, user.as_bytes());
            req.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
            req.add_attr(ATTR_NONCE, nonce.as_bytes());
            sock.send_to(&req.finish_signed(key), server_addr)
                .await
                .unwrap();
            let (n, _) = sock.recv_from(&mut buf).await.unwrap();
            assert_eq!(
                parse_stun_header(&buf[..n]).unwrap().0,
                MSG_CREATE_PERMISSION_SUCCESS
            );
        }

        // Renew both daemon and client authorization BEFORE the initial 600ms expiry
        let renewed_exp = unix_epoch_ms() + 60_000;
        let _ = turn.admit_session(
            "realm-r",
            Some("kr"),
            ws_d,
            "kr",
            Some("acct-r".into()),
            Some("tok-d2".into()),
            renewed_exp,
            true,
        );
        let _ = turn.admit_session(
            "realm-r",
            Some("kr"),
            ws_c,
            "cr",
            Some("acct-r".into()),
            Some("tok-c2".into()),
            renewed_exp,
            false,
        );

        // Wait PAST the original 600ms credential expiry!
        tokio::time::sleep(Duration::from_millis(750)).await;

        // TURN Refresh under original username MUST succeed and extend the allocation
        let tx_ref: [u8; 12] = *b"ref-rnw-0003";
        let mut req_ref = StunBuilder::new(MSG_REFRESH_REQUEST, tx_ref);
        req_ref.add_u32(ATTR_LIFETIME, 300);
        req_ref.add_attr(ATTR_USERNAME, u_c.as_bytes());
        req_ref.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_ref.add_attr(ATTR_NONCE, nonce_c.as_bytes());
        sock_c
            .send_to(&req_ref.finish_signed(&key_c), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_c.recv_from(&mut buf).await.unwrap();
        assert_eq!(parse_stun_header(&buf[..n]).unwrap().0, MSG_REFRESH_SUCCESS);

        // Bidirectional forwarding MUST still succeed past the initial expiry!
        let mut send_c = StunBuilder::new(MSG_SEND_INDICATION, *b"snd-rnw-0004");
        send_c.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_d);
        send_c.add_attr(ATTR_DATA, b"alive-after-renewal");
        sock_c.send_to(&send_c.finish(), server_addr).await.unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        let (kind, tx_in, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_DATA_INDICATION);
        assert_eq!(
            parse_attrs(body, &tx_in).data,
            Some(&b"alive-after-renewal"[..])
        );

        // Meanwhile, attempting a NEW Allocate with the SAME original credential
        // from a fresh UDP socket past its original `allocate_expires_at_ms` MUST
        // be refused with 401 Unauthorized (renewal stays scoped to the existing allocation)!
        let sock_new = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut req_probe = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"alc-prb-0005");
        req_probe.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        sock_new
            .send_to(&req_probe.finish(), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_new.recv_from(&mut buf).await.unwrap();
        let (k_p, tx_p, body_p) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(k_p, MSG_ALLOCATE_ERROR);
        let nonce_new = parse_attrs(body_p, &tx_p).nonce.unwrap().to_string();

        let mut req_new_alloc = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"alc-exp-0006");
        req_new_alloc.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        req_new_alloc.add_attr(ATTR_USERNAME, u_c.as_bytes());
        req_new_alloc.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_new_alloc.add_attr(ATTR_NONCE, nonce_new.as_bytes());
        sock_new
            .send_to(&req_new_alloc.finish_signed(&key_c), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_new.recv_from(&mut buf).await.unwrap();
        let (k_e, tx_e, body_e) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(k_e, MSG_ALLOCATE_ERROR);
        assert_eq!(
            parse_attrs(body_e, &tx_e).error_code,
            Some(401),
            "original credential must not open new allocations after its immutable allocate deadline"
        );

        task.abort();
    }

    #[test]
    fn turn_wildcard_with_public_host_advertises_reachable_address_and_rejects_private_for_public_peer(
    ) {
        // 1. Wildcard listener behind NAT with a configured public host advertises the public host's IP, not a private NIC
        let turn_pub = TurnService::new(
            TurnConfig {
                public_host: Some("198.51.100.42".into()),
                stun_port: 3478,
                bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                external_ip: None,
                port_range: (52200, 52299),
                allow_loopback_peers: false,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let remote_public: SocketAddr = "203.0.113.7:54321".parse().unwrap();
        assert_eq!(
            turn_pub.resolve_advertised_ip(remote_public),
            Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 42))),
            "wildcard listener with public_host must advertise reachable public address to remote peers"
        );

        // 2. Private bind_ip with no public_host/external_ip must NOT advertise a private IP to a public peer
        let turn_priv = TurnService::new(
            TurnConfig {
                public_host: None,
                stun_port: 3478,
                bind_ip: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
                external_ip: None,
                port_range: (52300, 52399),
                allow_loopback_peers: false,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        // To a private LAN peer, 10.0.0.5 IS reachable; to a public peer without public_host/external_ip, private 10.0.0.5 is NOT advertised
        let lan_peer: SocketAddr = "10.0.0.9:54321".parse().unwrap();
        assert_eq!(
            turn_priv.resolve_advertised_ip(lan_peer),
            Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)))
        );
        if let Some(ip) = turn_priv.resolve_advertised_ip(remote_public) {
            assert!(
                !is_private_or_loopback_ip(ip),
                "must never advertise a private/loopback address {ip} to public remote peer {remote_public}"
            );
        }
    }

    #[tokio::test]
    async fn turn_independent_signin_preserves_old_token_binding_and_revocation() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let revocations = RelayRevocationRegistry::new();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (52400, 52599),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            revocations.clone(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let creds = |ice: &[RelayIceServer]| {
            let s = ice.iter().find(|x| x.username.is_some()).unwrap();
            (s.username.clone().unwrap(), s.credential.clone().unwrap())
        };

        let exp1 = unix_epoch_ms() + 60_000;
        let ws_d: SocketAddr = "127.0.0.1:47001".parse().unwrap();
        let ws_c1: SocketAddr = "127.0.0.1:47002".parse().unwrap();
        let ws_c2: SocketAddr = "127.0.0.1:47003".parse().unwrap();
        let ice_d = turn.admit_session(
            "realm-i",
            Some("ki"),
            ws_d,
            "ki",
            Some("acct-i".into()),
            Some("tok-d".into()),
            exp1,
            true,
        );
        let ice_c1 = turn.admit_session(
            "realm-i",
            Some("ki"),
            ws_c1,
            "ci",
            Some("acct-i".into()),
            Some("tok-old".into()),
            exp1,
            false,
        );
        let ice_c1_unalloc = turn.admit_session(
            "realm-i",
            Some("ki"),
            ws_c1,
            "ci",
            Some("acct-i".into()),
            Some("tok-old-unalloc".into()),
            exp1,
            false,
        );
        let (u_d, p_d) = creds(&ice_d);
        let (u_c1, p_c1) = creds(&ice_c1);
        let (u_unalloc, _) = creds(&ice_c1_unalloc);

        let sock_d = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_c1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (relay_d, _, _) = allocate_for(&sock_d, server_addr, &u_d, &p_d).await;
        let (_relay_c1, nonce_c1, key_c1) = allocate_for(&sock_c1, server_addr, &u_c1, &p_c1).await;

        // Independent sign-in #2 on a DIFFERENT WebSocket connection (`ws_c2`) for
        // the exact same realm, target, role, and subject with `tok-new` and longer expiry!
        let exp2 = unix_epoch_ms() + 180_000;
        let ice_c2 = turn.admit_session(
            "realm-i",
            Some("ki"),
            ws_c2,
            "ci",
            Some("acct-i".into()),
            Some("tok-new".into()),
            exp2,
            false,
        );
        let (u_c2, p_c2) = creds(&ice_c2);

        // Neither the allocated nor unallocated ws_c1 credential may be extended or rebound by ws_c2!
        {
            let inner = turn.inner.lock().unwrap();
            let g1 = inner.sessions.get(&u_c1).unwrap();
            assert_eq!(g1.token_id.as_deref(), Some("tok-old"));
            assert!(g1.renewed_token_ids.is_empty());
            assert_eq!(g1.expires_at_ms, exp1);
            let gu = inner.sessions.get(&u_unalloc).unwrap();
            assert_eq!(gu.token_id.as_deref(), Some("tok-old-unalloc"));
            assert_eq!(gu.expires_at_ms, exp1);
        }

        // Revoking `tok-old` MUST immediately terminate sign-in #1's TURN credentials & allocation
        // while independent sign-in #2 (`tok-new`) continues working.
        revocations.revoke_token_id("tok-old", unix_epoch_ms() + 300_000);
        let grant_d = {
            turn.inner
                .lock()
                .unwrap()
                .sessions
                .get(&u_d)
                .unwrap()
                .clone()
        };
        assert!(!turn.is_peer_admitted(&grant_d, sock_c1.local_addr().unwrap()));
        let mut buf = [0_u8; 1024];
        let mut req_ref = StunBuilder::new(MSG_REFRESH_REQUEST, *b"ref-old-0001");
        req_ref.add_u32(ATTR_LIFETIME, 300);
        req_ref.add_attr(ATTR_USERNAME, u_c1.as_bytes());
        req_ref.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_ref.add_attr(ATTR_NONCE, nonce_c1.as_bytes());
        sock_c1
            .send_to(&req_ref.finish_signed(&key_c1), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_c1.recv_from(&mut buf).await.unwrap();
        assert_eq!(parse_stun_header(&buf[..n]).unwrap().0, MSG_REFRESH_ERROR);

        // Sign-in #2 (`tok-new`) still allocates & creates permissions cleanly.
        let sock_c2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (_relay_c2, nonce_c2, key_c2) = allocate_for(&sock_c2, server_addr, &u_c2, &p_c2).await;
        let mut req_p = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, *b"prm-new-0001");
        req_p.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(relay_d.ip(), 0));
        req_p.add_attr(ATTR_USERNAME, u_c2.as_bytes());
        req_p.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_p.add_attr(ATTR_NONCE, nonce_c2.as_bytes());
        sock_c2
            .send_to(&req_p.finish_signed(&key_c2), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_c2.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            parse_stun_header(&buf[..n]).unwrap().0,
            MSG_CREATE_PERMISSION_SUCCESS
        );

        task.abort();
    }

    #[tokio::test]
    async fn turn_retires_direct_endpoint_on_allocation_end_preventing_port_reuse() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (52600, 52799),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let creds = |ice: &[RelayIceServer]| {
            let s = ice.iter().find(|x| x.username.is_some()).unwrap();
            (s.username.clone().unwrap(), s.credential.clone().unwrap())
        };

        let exp = unix_epoch_ms() + 60_000;
        let ice_d = turn.admit_session(
            "realm-e",
            Some("ke"),
            "127.0.0.1:48001".parse().unwrap(),
            "ke",
            Some("acct-e".into()),
            None,
            exp,
            true,
        );
        let ice_c = turn.admit_session(
            "realm-e",
            Some("ke"),
            "127.0.0.1:48002".parse().unwrap(),
            "ce",
            Some("acct-e".into()),
            None,
            exp,
            false,
        );
        let ice_other = turn.admit_session(
            "realm-other",
            Some("ko"),
            "127.0.0.1:48003".parse().unwrap(),
            "co",
            Some("acct-o".into()),
            None,
            exp,
            false,
        );
        let (u_d, p_d) = creds(&ice_d);
        let (u_c, p_c) = creds(&ice_c);
        let (u_other, p_other) = creds(&ice_other);

        let sock_d = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let d_direct = sock_d.local_addr().unwrap();
        let (_relay_d, nonce_d, key_d) = allocate_for(&sock_d, server_addr, &u_d, &p_d).await;
        let (relay_c, nonce_c, key_c) = allocate_for(&sock_c, server_addr, &u_c, &p_c).await;
        let mut buf = [0_u8; 1024];

        // Client installs permission for daemon's IP; forwarding to d_direct works while D's allocation is live.
        let mut req_p = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, *b"prm-ret-0001");
        req_p.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(d_direct.ip(), 0));
        req_p.add_attr(ATTR_USERNAME, u_c.as_bytes());
        req_p.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_p.add_attr(ATTR_NONCE, nonce_c.as_bytes());
        sock_c
            .send_to(&req_p.finish_signed(&key_c), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_c.recv_from(&mut buf).await.unwrap();
        assert_eq!(
            parse_stun_header(&buf[..n]).unwrap().0,
            MSG_CREATE_PERMISSION_SUCCESS
        );

        // Conflicting ownership from another session on the SAME active UDP port
        // MUST be rejected across Allocate (437), Refresh(0) (441), CreatePermission (441),
        // and ChannelBind (441) without modifying or removing D's allocation!
        let key_other = long_term_key(&u_other, TURN_REALM, &p_other);
        let mut req_conflict = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"alc-cnf-0001");
        req_conflict.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        req_conflict.add_attr(ATTR_USERNAME, u_other.as_bytes());
        req_conflict.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_conflict.add_attr(ATTR_NONCE, nonce_d.as_bytes());
        sock_d
            .send_to(&req_conflict.finish_signed(&key_other), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        let (kind, tx_c, body_c) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_ALLOCATE_ERROR);
        assert_eq!(parse_attrs(body_c, &tx_c).error_code, Some(437));

        let mut req_steal_rel = StunBuilder::new(MSG_REFRESH_REQUEST, *b"rel-cnf-0002");
        req_steal_rel.add_u32(ATTR_LIFETIME, 0);
        req_steal_rel.add_attr(ATTR_USERNAME, u_other.as_bytes());
        req_steal_rel.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_steal_rel.add_attr(ATTR_NONCE, nonce_d.as_bytes());
        sock_d
            .send_to(&req_steal_rel.finish_signed(&key_other), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        let (kind, tx_c, body_c) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_REFRESH_ERROR);
        assert_eq!(parse_attrs(body_c, &tx_c).error_code, Some(441));

        let mut req_steal_perm = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, *b"prm-cnf-0003");
        req_steal_perm.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(relay_c.ip(), 0));
        req_steal_perm.add_attr(ATTR_USERNAME, u_other.as_bytes());
        req_steal_perm.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_steal_perm.add_attr(ATTR_NONCE, nonce_d.as_bytes());
        sock_d
            .send_to(&req_steal_perm.finish_signed(&key_other), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        let (kind, tx_c, body_c) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_CREATE_PERMISSION_ERROR);
        assert_eq!(parse_attrs(body_c, &tx_c).error_code, Some(441));

        let mut req_steal_bind = StunBuilder::new(MSG_CHANNEL_BIND_REQUEST, *b"bnd-cnf-0004");
        req_steal_bind.add_attr(ATTR_CHANNEL_NUMBER, &[0x40, 0x05, 0, 0]);
        req_steal_bind.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_c);
        req_steal_bind.add_attr(ATTR_USERNAME, u_other.as_bytes());
        req_steal_bind.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_steal_bind.add_attr(ATTR_NONCE, nonce_d.as_bytes());
        sock_d
            .send_to(&req_steal_bind.finish_signed(&key_other), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        let (kind, tx_c, body_c) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_CHANNEL_BIND_ERROR);
        assert_eq!(parse_attrs(body_c, &tx_c).error_code, Some(441));

        // D's allocation MUST still be intact and owned by D!
        assert!(turn
            .inner
            .lock()
            .unwrap()
            .allocations
            .contains_key(&d_direct));

        // Release D's allocation (`Refresh(lifetime = 0)`) while D's session stays admitted!
        let mut req_rel = StunBuilder::new(MSG_REFRESH_REQUEST, *b"rel-ret-0001");
        req_rel.add_u32(ATTR_LIFETIME, 0);
        req_rel.add_attr(ATTR_USERNAME, u_d.as_bytes());
        req_rel.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req_rel.add_attr(ATTR_NONCE, nonce_d.as_bytes());
        sock_d
            .send_to(&req_rel.finish_signed(&key_d), server_addr)
            .await
            .unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        assert_eq!(parse_stun_header(&buf[..n]).unwrap().0, MSG_REFRESH_SUCCESS);

        // Drop D's socket and simulate a shared NAT recycling the EXACT same `(ip, port)`!
        drop(sock_d);
        let recycled = UdpSocket::bind(d_direct).await.unwrap();

        // Even though D's session is still admitted in `inner.sessions`, its retired
        // endpoint MUST be rejected in both directions!
        let mut send_out = StunBuilder::new(MSG_SEND_INDICATION, *b"snd-ret-0001");
        send_out.add_xor_addr(ATTR_XOR_PEER_ADDRESS, d_direct);
        send_out.add_attr(ATTR_DATA, b"must-not-reach-recycled-port");
        sock_c
            .send_to(&send_out.finish(), server_addr)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), recycled.recv_from(&mut buf))
                .await
                .is_err()
        );

        recycled
            .send_to(b"spoof-from-recycled-port", relay_c)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(120), sock_c.recv_from(&mut buf))
                .await
                .is_err()
        );

        task.abort();
    }

    #[tokio::test]
    async fn turn_wildcard_dns_public_host_matches_socket_family_and_carries_traffic() {
        // 1. Address-family selection: IPv4 wildcard socket MUST reject AAAA-only resolution
        //    and select IPv4 from mixed AAAA+A results.
        let v6_only = vec!["[2001:db8::1]:3478".parse::<SocketAddr>().unwrap()];
        assert_eq!(TurnService::select_resolved_ip(v6_only, true, false), None);
        let mixed = vec![
            "[2001:db8::1]:3478".parse::<SocketAddr>().unwrap(),
            "198.51.100.77:3478".parse::<SocketAddr>().unwrap(),
        ];
        assert_eq!(
            TurnService::select_resolved_ip(mixed, true, false),
            Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 77)))
        );

        // 2. Real DNS hostname ("localhost") on an IPv4 wildcard (`0.0.0.0`) listener:
        //    MUST advertise IPv4 (matching the bound IPv4 socket) AND carry real UDP traffic!
        let server_sock = UdpSocket::bind("0.0.0.0:0").await.unwrap();
        let port = server_sock.local_addr().unwrap().port();
        let server_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("localhost".into()),
                stun_port: port,
                bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                external_ip: None,
                port_range: (52800, 52999),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let creds = |ice: &[RelayIceServer]| {
            let s = ice.iter().find(|x| x.username.is_some()).unwrap();
            (s.username.clone().unwrap(), s.credential.clone().unwrap())
        };

        let exp = unix_epoch_ms() + 60_000;
        let ice_d = turn.admit_session(
            "realm-dns",
            Some("kd"),
            "127.0.0.1:49001".parse().unwrap(),
            "kd",
            None,
            None,
            exp,
            true,
        );
        let ice_c = turn.admit_session(
            "realm-dns",
            Some("kd"),
            "127.0.0.1:49002".parse().unwrap(),
            "cd",
            None,
            None,
            exp,
            false,
        );
        let (u_d, p_d) = creds(&ice_d);
        let (u_c, p_c) = creds(&ice_c);

        let sock_d = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (relay_d, nonce_d, key_d) = allocate_for(&sock_d, server_addr, &u_d, &p_d).await;
        let (relay_c, nonce_c, key_c) = allocate_for(&sock_c, server_addr, &u_c, &p_c).await;
        assert!(
            relay_d.is_ipv4() && !relay_d.ip().is_unspecified(),
            "got {relay_d}"
        );
        assert!(
            relay_c.is_ipv4() && !relay_c.ip().is_unspecified(),
            "got {relay_c}"
        );

        let mut buf = [0_u8; 1024];
        for (sock, target_ip, user, nonce, key, tx) in [
            (
                &sock_c,
                relay_d.ip(),
                &u_c,
                &nonce_c,
                &key_c,
                *b"prm-dns-0001",
            ),
            (
                &sock_d,
                relay_c.ip(),
                &u_d,
                &nonce_d,
                &key_d,
                *b"prm-dns-0002",
            ),
        ] {
            let mut req = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx);
            req.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(target_ip, 0));
            req.add_attr(ATTR_USERNAME, user.as_bytes());
            req.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
            req.add_attr(ATTR_NONCE, nonce.as_bytes());
            sock.send_to(&req.finish_signed(key), server_addr)
                .await
                .unwrap();
            let (n, _) = sock.recv_from(&mut buf).await.unwrap();
            assert_eq!(
                parse_stun_header(&buf[..n]).unwrap().0,
                MSG_CREATE_PERMISSION_SUCCESS
            );
        }

        // Send a real datagram through the DNS-advertised relayed candidate!
        let mut snd = StunBuilder::new(MSG_SEND_INDICATION, *b"snd-dns-0001");
        snd.add_xor_addr(ATTR_XOR_PEER_ADDRESS, relay_d);
        snd.add_attr(ATTR_DATA, b"dns-wildcard-candidate-ok");
        sock_c.send_to(&snd.finish(), server_addr).await.unwrap();
        let (n, _) = sock_d.recv_from(&mut buf).await.unwrap();
        let (kind, tx_in, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_DATA_INDICATION);
        assert_eq!(
            parse_attrs(body, &tx_in).data,
            Some(&b"dns-wildcard-candidate-ok"[..])
        );

        task.abort();
    }
}
