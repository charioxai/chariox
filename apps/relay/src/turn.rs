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
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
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
    token_id: Option<String>,
    daemon_id: Option<String>,
    expires_at_ms: u64,
    is_daemon: bool,
    #[allow(dead_code)]
    peer_ip: IpAddr,
}

struct Allocation {
    realm_id: String,
    #[allow(dead_code)]
    daemon_id: Option<String>,
    username: String,
    client_addr: SocketAddr,
    relay_addr: SocketAddr,
    relay_socket: Arc<UdpSocket>,
    expires_at: Instant,
    /// Permitted peer IPs -> expiry.
    permissions: HashMap<IpAddr, Instant>,
    /// Channel number (`0x4000..=0x7FFF`) -> (peer_addr, expiry).
    channels: HashMap<u16, (SocketAddr, Instant)>,
    /// Reverse map peer_addr -> channel number.
    peer_channels: HashMap<SocketAddr, u16>,
    task_abort: tokio::task::AbortHandle,
}

#[derive(Default)]
struct TurnInner {
    /// username -> session grant minted for an admitted relay connection.
    sessions: HashMap<String, TurnSessionGrant>,
    /// `(realm_id, daemon_id)` -> active daemon observed IPs.
    daemon_ips: HashMap<(String, String), HashSet<IpAddr>>,
    /// `(realm_id, daemon_id)` -> admitted client observed IPs.
    client_ips: HashMap<(String, String), HashSet<IpAddr>>,
    /// `realm_id` -> observed daemon IPs in that realm (for K2K peer admission).
    realm_daemon_ips: HashMap<String, HashSet<IpAddr>>,
    /// Active TURN relay addresses mapped to `(realm_id, daemon_id)` so two
    /// symmetric-NAT peers can communicate through each other's TURN relay sockets.
    relay_addrs: HashMap<SocketAddr, (String, Option<String>)>,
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
        let allocs = self
            .inner
            .lock()
            .map(|g| g.allocations.len())
            .unwrap_or(0);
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

    pub fn update_network(&self, bind_addr: SocketAddr, external_ip: Option<IpAddr>, port_range: (u16, u16)) {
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
    /// and records its peer IP in the session admission table.
    pub fn admit_session(
        &self,
        realm_id: &str,
        daemon_id: Option<&str>,
        peer_ip: IpAddr,
        subject: &str,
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
        let exp_sec = expires_at_ms / 1000;
        let mut tag_bytes = [0_u8; 12];
        fill_random(&mut tag_bytes);
        let tag = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tag_bytes);
        let username = format!("{exp_sec}:{tag}");
        let credential = self.derive_credential(&username);

        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.sessions.retain(|_, s| s.expires_at_ms > now_ms);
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
            if is_daemon {
                if let Some(did) = daemon_id {
                    inner
                        .daemon_ips
                        .entry((realm_id.to_string(), did.to_string()))
                        .or_default()
                        .insert(peer_ip);
                }
                inner
                    .realm_daemon_ips
                    .entry(realm_id.to_string())
                    .or_default()
                    .insert(peer_ip);
            } else if let Some(did) = daemon_id {
                inner
                    .client_ips
                    .entry((realm_id.to_string(), did.to_string()))
                    .or_default()
                    .insert(peer_ip);
            }
            inner.sessions.insert(
                username.clone(),
                TurnSessionGrant {
                    username: username.clone(),
                    realm_id: realm_id.to_string(),
                    subject: subject.to_string(),
                    token_id,
                    daemon_id: daemon_id.map(str::to_string),
                    expires_at_ms,
                    is_daemon,
                    peer_ip,
                },
            );
        }

        let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if cfg.stun_port == 0 {
            return Vec::new();
        }
        let host = cfg
            .public_host
            .or_else(|| (!cfg.bind_ip.is_unspecified()).then(|| cfg.bind_ip.to_string()))
            .unwrap_or_default();
        let host_fmt = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        vec![
            RelayIceServer {
                urls: vec![format!("stun:{host_fmt}:{}", cfg.stun_port)],
                username: None,
                credential: None,
                expires_at_ms: None,
            },
            RelayIceServer {
                urls: vec![format!("turn:{host_fmt}:{}?transport=udp", cfg.stun_port)],
                username: Some(username),
                credential: Some(credential),
                expires_at_ms: Some(expires_at_ms),
            },
        ]
    }

    pub fn record_peer_ip(&self, realm_id: &str, daemon_id: &str, ip: IpAddr, is_daemon: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if is_daemon {
            inner
                .daemon_ips
                .entry((realm_id.to_string(), daemon_id.to_string()))
                .or_default()
                .insert(ip);
            inner
                .realm_daemon_ips
                .entry(realm_id.to_string())
                .or_default()
                .insert(ip);
        } else {
            inner
                .client_ips
                .entry((realm_id.to_string(), daemon_id.to_string()))
                .or_default()
                .insert(ip);
        }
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
        let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&mac.finalize().into_bytes()[..12]);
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
        let expected =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&mac.finalize().into_bytes()[..12]);
        sig == expected
    }

    fn verify_session_and_integrity(
        &self,
        packet: &[u8],
        attrs: &ParsedAttrs<'_>,
        client: SocketAddr,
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
        if grant.expires_at_ms <= now_ms {
            return Err(401);
        }
        if self.revocations.is_session_revoked(
            grant.token_id.as_deref(),
            None,
            &grant.subject,
            now_ms,
        ) {
            return Err(401);
        }
        let password = self.derive_credential(username);
        let key = long_term_key(username, TURN_REALM, &password);
        if !verify_message_integrity(packet, mi_offset, mi_value, &key) {
            return Err(401);
        }
        Ok(grant)
    }

    /// Strict peer admission check: only admitted peers in the SAME realm or
    /// another active TURN allocation belonging to an admitted peer in the SAME
    /// realm are allowed. Loopback/link-local/metadata/multicast are blocked.
    fn is_peer_admitted(&self, grant: &TurnSessionGrant, peer: SocketAddr) -> bool {
        let allow_loopback = self
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .allow_loopback_peers;
        if !is_routable_peer_ip(peer.ip(), allow_loopback) {
            return false;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // 1. Check if `peer` is another active TURN allocation in the same realm & compatible target.
        // Note: RFC 8656 CreatePermission carries port 0 (IP-only permission), so match any
        // active allocation at `peer.ip()` in the same realm when port == 0.
        let matches_alloc = |alloc_realm: &String, alloc_daemon: &Option<String>| {
            if alloc_realm != &grant.realm_id {
                return false;
            }
            if grant.is_daemon {
                return true;
            }
            grant.daemon_id.is_none() || grant.daemon_id == *alloc_daemon
        };
        if peer.port() == 0 {
            if inner
                .relay_addrs
                .iter()
                .any(|(addr, (r, d))| addr.ip() == peer.ip() && matches_alloc(r, d))
            {
                return true;
            }
        } else if let Some((alloc_realm, alloc_daemon)) = inner.relay_addrs.get(&peer) {
            if matches_alloc(alloc_realm, alloc_daemon) {
                return true;
            }
        }
        // 2. Check direct observed peer IPs for the admitted session
        if grant.is_daemon {
            if inner
                .realm_daemon_ips
                .get(&grant.realm_id)
                .is_some_and(|ips| ips.contains(&peer.ip()))
            {
                return true;
            }
            if let Some(did) = &grant.daemon_id {
                if inner
                    .client_ips
                    .get(&(grant.realm_id.clone(), did.clone()))
                    .is_some_and(|ips| ips.contains(&peer.ip()))
                {
                    return true;
                }
            }
            false
        } else {
            let Some(did) = &grant.daemon_id else {
                return false;
            };
            inner
                .daemon_ips
                .get(&(grant.realm_id.clone(), did.clone()))
                .is_some_and(|ips| ips.contains(&peer.ip()))
        }
    }

    async fn bind_relay_socket(&self) -> Option<(UdpSocket, SocketAddr)> {
        let (bind_ip, external_ip, (start, end)) = {
            let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
            (cfg.bind_ip, cfg.external_ip, cfg.port_range)
        };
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
                    let advertised_ip = external_ip.unwrap_or(local.ip());
                    let advertised = SocketAddr::new(advertised_ip, local.port());
                    return Some((sock, advertised));
                }
            }
        }
        // Fallback to ephemeral port if configured range is exhausted
        let sock = UdpSocket::bind(SocketAddr::new(bind_ip, 0)).await.ok()?;
        let local = sock.local_addr().ok()?;
        let advertised = SocketAddr::new(external_ip.unwrap_or(local.ip()), local.port());
        Some((sock, advertised))
    }

    fn cleanup_expired(&self) {
        let now = Instant::now();
        let mut expired = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.allocations.retain(|_, alloc| {
                let guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
                if guard.expires_at <= now {
                    expired.push((guard.relay_addr, guard.task_abort.clone()));
                    false
                } else {
                    true
                }
            });
            for (relay_addr, abort) in expired {
                inner.relay_addrs.remove(&relay_addr);
                abort.abort();
            }
        }
    }

    fn remove_allocation(&self, client: SocketAddr) {
        let removed = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.allocations.remove(&client)
        };
        if let Some(alloc) = removed {
            let guard = alloc.lock().unwrap_or_else(|e| e.into_inner());
            let relay_addr = guard.relay_addr;
            guard.task_abort.abort();
            drop(guard);
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.relay_addrs.remove(&relay_addr);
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
    let grant = match turn.verify_session_and_integrity(packet, attrs, source) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_ALLOCATE_ERROR,
                tx,
                code,
                if code == 438 { "Stale Nonce" } else { "Unauthorized" },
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
    // Record client's observed UDP NAT IP for its admitted session too!
    if let Some(did) = &grant.daemon_id {
        turn.record_peer_ip(&grant.realm_id, did, source.ip(), grant.is_daemon);
    }
    // Check existing allocation for this 5-tuple
    if let Some(existing) = {
        let inner = turn.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.allocations.get(&source).cloned()
    } {
        let (relay_addr, remaining) = {
            let g = existing.lock().unwrap_or_else(|e| e.into_inner());
            (
                g.relay_addr,
                g.expires_at
                    .saturating_duration_since(Instant::now())
                    .as_secs() as u32,
            )
        };
        let key = long_term_key(&grant.username, TURN_REALM, &turn.derive_credential(&grant.username));
        let resp = build_allocate_success(tx, relay_addr, source, remaining.max(1), &key);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }

    if turn
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocations
        .len()
        >= MAX_ALLOCATIONS
    {
        let resp = build_error_response(MSG_ALLOCATE_ERROR, tx, 486, "Allocation Quota Reached", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    }

    let Some((relay_socket, relay_addr)) = turn.bind_relay_socket().await else {
        let resp = build_error_response(MSG_ALLOCATE_ERROR, tx, 508, "Insufficient Capacity", None, None);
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
            let Some(alloc_arc) = alloc_slot_rx.lock().unwrap_or_else(|e| e.into_inner()).clone()
            else {
                continue;
            };
            let (permitted, bound_channel, client_addr) = {
                let mut a = alloc_arc.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                if a.expires_at <= now {
                    break;
                }
                a.permissions.retain(|_, exp| *exp > now);
                let ok = a.permissions.contains_key(&peer_addr.ip());
                let ch = a.peer_channels.get(&peer_addr).copied();
                (ok, ch, a.client_addr)
            };
            if !permitted {
                continue;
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
        realm_id: grant.realm_id.clone(),
        daemon_id: grant.daemon_id.clone(),
        username: grant.username.clone(),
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
            .relay_addrs
            .insert(relay_addr, (grant.realm_id.clone(), grant.daemon_id.clone()));
        // Also record the authenticated peer's observed UDP source IP so TURN
        // peer admission still matches when WebSocket connections arrive via
        // a local reverse proxy (e.g. Caddy on 127.0.0.1).
        if grant.is_daemon {
            if let Some(did) = &grant.daemon_id {
                inner
                    .daemon_ips
                    .entry((grant.realm_id.clone(), did.clone()))
                    .or_default()
                    .insert(source.ip());
            }
            inner
                .realm_daemon_ips
                .entry(grant.realm_id.clone())
                .or_default()
                .insert(source.ip());
        } else if let Some(did) = &grant.daemon_id {
            inner
                .client_ips
                .entry((grant.realm_id.clone(), did.clone()))
                .or_default()
                .insert(source.ip());
        }
    }
    let key = long_term_key(&grant.username, TURN_REALM, &turn.derive_credential(&grant.username));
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
    let grant = match turn.verify_session_and_integrity(packet, attrs, source) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_REFRESH_ERROR,
                tx,
                code,
                if code == 438 { "Stale Nonce" } else { "Unauthorized" },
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
        let resp = build_error_response(MSG_REFRESH_ERROR, tx, 437, "Allocation Mismatch", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    let requested = attrs.lifetime.unwrap_or(DEFAULT_ALLOCATION_LIFETIME_SECS);
    let granted = if requested == 0 {
        turn.remove_allocation(source);
        0
    } else {
        let secs = requested.min(MAX_ALLOCATION_LIFETIME_SECS);
        let wrong_creds = {
            let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
            if g.username != grant.username {
                true
            } else {
                g.expires_at = Instant::now() + Duration::from_secs(u64::from(secs));
                false
            }
        };
        if wrong_creds {
            let resp = build_error_response(MSG_REFRESH_ERROR, tx, 441, "Wrong Credentials", None, None);
            let _ = main_socket.send_to(&resp, source).await;
            return;
        }
        secs
    };
    let key = long_term_key(&grant.username, TURN_REALM, &turn.derive_credential(&grant.username));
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
    let grant = match turn.verify_session_and_integrity(packet, attrs, source) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_CREATE_PERMISSION_ERROR,
                tx,
                code,
                if code == 438 { "Stale Nonce" } else { "Unauthorized" },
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
        let resp = build_error_response(MSG_CREATE_PERMISSION_ERROR, tx, 437, "Allocation Mismatch", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    if attrs.peer_addrs.is_empty() {
        let resp = build_error_response(MSG_CREATE_PERMISSION_ERROR, tx, 400, "Bad Request", None, None);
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
    let key = long_term_key(&grant.username, TURN_REALM, &turn.derive_credential(&grant.username));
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
    let grant = match turn.verify_session_and_integrity(packet, attrs, source) {
        Ok(g) => g,
        Err(code) => {
            let nonce = turn.issue_nonce(source);
            let resp = build_error_response(
                MSG_CHANNEL_BIND_ERROR,
                tx,
                code,
                if code == 438 { "Stale Nonce" } else { "Unauthorized" },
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
        let resp = build_error_response(MSG_CHANNEL_BIND_ERROR, tx, 437, "Allocation Mismatch", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    let (Some(channel), Some(peer)) = (attrs.channel_number, attrs.peer_addrs.first().copied()) else {
        let resp = build_error_response(MSG_CHANNEL_BIND_ERROR, tx, 400, "Bad Request", None, None);
        let _ = main_socket.send_to(&resp, source).await;
        return;
    };
    if !(0x4000..=0x7FFF).contains(&channel) {
        let resp = build_error_response(MSG_CHANNEL_BIND_ERROR, tx, 400, "Invalid Channel Number", None, None);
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
    let key = long_term_key(&grant.username, TURN_REALM, &turn.derive_credential(&grant.username));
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
    let (relay_socket, realm_id) = {
        let mut g = alloc.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if g.expires_at <= now {
            return;
        }
        g.permissions.retain(|_, exp| *exp > now);
        if !g.permissions.contains_key(&peer.ip()) {
            return;
        }
        (Arc::clone(&g.relay_socket), g.realm_id.clone())
    };
    turn.meter.record(&realm_id, TURN_SCOPE, Direction::In, data.len());
    if relay_socket.send_to(data, peer).await.is_ok() {
        turn.meter.record(&realm_id, TURN_SCOPE, Direction::Out, data.len());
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
    let (relay_socket, peer, realm_id) = {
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
        (Arc::clone(&g.relay_socket), *peer, g.realm_id.clone())
    };
    turn.meter.record(&realm_id, TURN_SCOPE, Direction::In, data.len());
    if relay_socket.send_to(data, peer).await.is_ok() {
        turn.meter.record(&realm_id, TURN_SCOPE, Direction::Out, data.len());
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
        self.buf.extend_from_slice(&(value.len() as u16).to_be_bytes());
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

fn is_routable_peer_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return allow_loopback;
            }
            !v4.is_unspecified()
                && !v4.is_broadcast()
                && !v4.is_multicast()
                && !v4.is_link_local()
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
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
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
                port_range: (49152, 65535),
                allow_loopback_peers: true,
            },
            meter.clone(),
            revocations.clone(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));

        // Admit daemon + client in realm-a
        let exp = unix_epoch_ms() + 60_000;
        let _ = turn.admit_session("realm-a", Some("k1"), IpAddr::V4(Ipv4Addr::LOCALHOST), "k1", None, exp, true);
        let ice = turn.admit_session("realm-a", Some("k1"), IpAddr::V4(Ipv4Addr::LOCALHOST), "browser-1", Some("tok-1".into()), exp, false);
        let turn_srv = ice.iter().find(|s| s.username.is_some()).unwrap();
        let user = turn_srv.username.as_deref().unwrap();
        let pass = turn_srv.credential.as_deref().unwrap();
        let key = long_term_key(user, TURN_REALM, pass);

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = peer.local_addr().unwrap();

        // 1. Unauthenticated Allocate -> 401 + REALM + NONCE
        let tx1: [u8; 12] = *b"alloc-tx-001";
        let mut req1 = StunBuilder::new(MSG_ALLOCATE_REQUEST, tx1);
        req1.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        client.send_to(&req1.finish(), server_addr).await.unwrap();
        let mut buf = [0_u8; 1024];
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_ALLOCATE_ERROR);
        let a1 = parse_attrs(body, &tx1);
        assert_eq!(a1.error_code, Some(401));
        let nonce = a1.nonce.unwrap().to_string();

        // 2. Authenticated Allocate -> 200 with XOR-RELAYED-ADDRESS
        let tx2: [u8; 12] = *b"alloc-tx-002";
        let mut req2 = StunBuilder::new(MSG_ALLOCATE_REQUEST, tx2);
        req2.add_attr(ATTR_REQUESTED_TRANSPORT, &[TRANSPORT_UDP, 0, 0, 0]);
        req2.add_attr(ATTR_USERNAME, user.as_bytes());
        req2.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req2.add_attr(ATTR_NONCE, nonce.as_bytes());
        client.send_to(&req2.finish_signed(&key), server_addr).await.unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_ALLOCATE_SUCCESS);
        let a2 = parse_attrs(body, &tx2);
        let relay_addr = a2.relayed_addr.unwrap();

        // 3. Unadmitted peer IP -> CreatePermission refused with 403
        let tx3: [u8; 12] = *b"perm-bad-003";
        let mut req3 = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx3);
        req3.add_xor_addr(ATTR_XOR_PEER_ADDRESS, "203.0.113.99:9999".parse().unwrap());
        req3.add_attr(ATTR_USERNAME, user.as_bytes());
        req3.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req3.add_attr(ATTR_NONCE, nonce.as_bytes());
        client.send_to(&req3.finish_signed(&key), server_addr).await.unwrap();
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
        client.send_to(&req4.finish_signed(&key), server_addr).await.unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, _) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_CHANNEL_BIND_SUCCESS);

        // Client -> TURN -> Peer via ChannelData
        client.send_to(&build_channel_data(0x4000, b"opaque-dtls-hello"), server_addr).await.unwrap();
        let (n, from) = peer.recv_from(&mut buf).await.unwrap();
        assert_eq!(from, relay_addr);
        assert_eq!(&buf[..n], b"opaque-dtls-hello");

        // Peer -> TURN -> Client via ChannelData
        peer.send_to(b"opaque-dtls-reply", relay_addr).await.unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 0x4000);
        assert_eq!(&buf[4..n], b"opaque-dtls-reply");

        // Metering check: both directions counted under ("realm-a", "turn")
        let snap = meter.snapshot();
        let counters = snap.get(&("realm-a".to_string(), TURN_SCOPE.to_string())).unwrap();
        assert_eq!(counters.bytes_in, (b"opaque-dtls-hello".len() + b"opaque-dtls-reply".len()) as u64);
        assert_eq!(counters.bytes_out, (b"opaque-dtls-hello".len() + b"opaque-dtls-reply".len()) as u64);
        assert_eq!(counters.frames_in, 2);
        assert_eq!(counters.frames_out, 2);

        // 5. Revoked token -> Refresh rejected with 401
        revocations.revoke_token_id("tok-1", unix_epoch_ms() + 60_000);
        let tx5: [u8; 12] = *b"ref-rev-0005";
        let mut req5 = StunBuilder::new(MSG_REFRESH_REQUEST, tx5);
        req5.add_u32(ATTR_LIFETIME, 300);
        req5.add_attr(ATTR_USERNAME, user.as_bytes());
        req5.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        req5.add_attr(ATTR_NONCE, nonce.as_bytes());
        client.send_to(&req5.finish_signed(&key), server_addr).await.unwrap();
        let (n, _) = client.recv_from(&mut buf).await.unwrap();
        let (kind, _, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_REFRESH_ERROR);
        assert_eq!(parse_attrs(body, &tx5).error_code, Some(401));

        task.abort();
    }
}
