//! RFC 8656 TURN over UDP client for kernel, CLI (`--rtc-dial`), and K2K direct
//! WebRTC endpoints.
//!
//! Uses the short-lived credentials emitted by `chariox-relay` (`DaemonIceServers`
//! / `ClientConnected.ice_servers`) and reuses `chariox_relay::turn` wire codecs.
//! Traffic carried inside `SendIndication` / `DataIndication` is DTLS/SCTP
//! end-to-end; the relay only sees opaque UDP datagrams.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chariox_relay::protocol::RelayIceServer;
use chariox_relay::turn::{
    self, long_term_key, parse_attrs, parse_stun_header, StunBuilder, ATTR_LIFETIME, ATTR_NONCE,
    ATTR_REALM, ATTR_REQUESTED_TRANSPORT, ATTR_USERNAME, ATTR_XOR_PEER_ADDRESS,
    MSG_ALLOCATE_ERROR, MSG_ALLOCATE_REQUEST, MSG_ALLOCATE_SUCCESS,
    MSG_CREATE_PERMISSION_ERROR, MSG_CREATE_PERMISSION_REQUEST, MSG_CREATE_PERMISSION_SUCCESS,
    MSG_DATA_INDICATION, MSG_REFRESH_ERROR, MSG_REFRESH_REQUEST, TURN_REALM,
};
use rand::RngCore;
use tokio::net::UdpSocket;
use tokio::time::timeout;

const PROTO_UDP: u8 = 17;
const DEFAULT_LIFETIME_SECS: u32 = 600;
const PERMISSION_REFRESH_SECS: u64 = 240;

pub(crate) struct TurnClient {
    socket: Arc<UdpSocket>,
    local_addr: SocketAddr,
    server_addr: SocketAddr,
    relayed_addr: SocketAddr,
    #[allow(dead_code)]
    mapped_addr: Option<SocketAddr>,
    username: String,
    realm: String,
    nonce: String,
    key: [u8; 16],
    lifetime_secs: u32,
    permitted_ips: HashMap<IpAddr, Instant>,
}

impl TurnClient {
    /// Allocates a TURN/UDP relay address using the first usable `turn:` server
    /// from `ice_servers`. Returns `None` if no TURN server is configured or
    /// allocation fails within `budget`.
    pub(crate) async fn allocate(
        ice_servers: &[RelayIceServer],
        relay_url: Option<&str>,
        budget: Duration,
    ) -> Option<Self> {
        let deadline = Instant::now() + budget;
        for server in ice_servers {
            let (Some(username), Some(credential)) =
                (server.username.as_deref(), server.credential.as_deref())
            else {
                continue;
            };
            for url in &server.urls {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return None;
                }
                let Some((host, port)) = parse_turn_udp_url(url, relay_url) else {
                    continue;
                };
                if let Some(client) =
                    allocate_one(&host, port, username, credential, remaining).await
                {
                    return Some(client);
                }
            }
        }
        None
    }

    pub(crate) fn socket(&self) -> Arc<UdpSocket> {
        Arc::clone(&self.socket)
    }

    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub(crate) fn relayed_addr(&self) -> SocketAddr {
        self.relayed_addr
    }

    #[allow(dead_code)]
    pub(crate) fn mapped_addr(&self) -> Option<SocketAddr> {
        self.mapped_addr
    }

    pub(crate) fn server_addr(&self) -> SocketAddr {
        self.server_addr
    }

    pub(crate) fn refresh_interval(&self) -> Duration {
        Duration::from_secs(u64::from((self.lifetime_secs / 2).max(30)))
    }

    /// Ensures a TURN permission exists for `peer_ip` (refreshed every 240 s).
    pub(crate) async fn ensure_permission(&mut self, peer_ip: IpAddr) {
        if peer_ip.is_unspecified() || peer_ip.is_multicast() {
            return;
        }
        let now = Instant::now();
        if let Some(at) = self.permitted_ips.get(&peer_ip) {
            if now.duration_since(*at) < Duration::from_secs(PERMISSION_REFRESH_SECS) {
                return;
            }
        }
        self.permitted_ips.insert(peer_ip, now);
        let pkt = self.build_create_permission(peer_ip);
        let _ = self.socket.send_to(&pkt, self.server_addr).await;
    }

    /// Pre-installs TURN permissions for every candidate IP in a remote SDP and
    /// waits briefly for server acknowledgement so early peer ICE checks succeed.
    pub(crate) async fn prime_permissions_from_sdp(&mut self, sdp: &str) {
        let ips = extract_sdp_candidate_ips(sdp);
        if ips.is_empty() {
            return;
        }
        let mut expected = 0usize;
        for ip in ips {
            if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
                continue;
            }
            if self.server_addr.is_ipv4() != ip.is_ipv4() {
                continue;
            }
            self.ensure_permission(ip).await;
            expected += 1;
        }
        if expected == 0 {
            return;
        }
        let mut buf = [0_u8; 1500];
        let deadline = Instant::now() + Duration::from_millis(120);
        let mut acks = 0usize;
        while acks < expected {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match timeout(rem, self.socket.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) if src == self.server_addr => {
                    if let Some((kind, tx, body)) = parse_stun_header(&buf[..n]) {
                        if kind == MSG_CREATE_PERMISSION_SUCCESS {
                            acks += 1;
                        } else if kind == MSG_CREATE_PERMISSION_ERROR {
                            let attrs = parse_attrs(body, &tx);
                            if attrs.error_code == Some(438) {
                                if let Some(nonce) = attrs.nonce {
                                    self.nonce = nonce.to_string();
                                }
                            }
                            acks += 1;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    /// Wraps `payload` in a TURN `SendIndication` to `peer` (installing a
    /// permission for `peer.ip()` if not yet present).
    pub(crate) async fn send_to_peer(&mut self, peer: SocketAddr, payload: &[u8]) {
        self.ensure_permission(peer.ip()).await;
        let wire = turn::build_send_indication(peer, payload);
        let _ = self.socket.send_to(&wire, self.server_addr).await;
    }

    /// Unwraps an inbound TURN packet received from `self.server_addr`.
    /// Returns `Some((peer_addr, payload))` for relayed peer datagrams.
    pub(crate) fn unwrap_datagram(&mut self, packet: &[u8]) -> Option<(SocketAddr, Vec<u8>)> {
        let (kind, tx, body) = parse_stun_header(packet)?;
        match kind {
            MSG_DATA_INDICATION => {
                let attrs = parse_attrs(body, &tx);
                let peer = attrs.peer_addrs.first().copied()?;
                let data = attrs.data?;
                Some((peer, data.to_vec()))
            }
            MSG_CREATE_PERMISSION_ERROR | MSG_REFRESH_ERROR => {
                let attrs = parse_attrs(body, &tx);
                if attrs.error_code == Some(438) {
                    if let Some(nonce) = attrs.nonce {
                        self.nonce = nonce.to_string();
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Sends a TURN `Refresh` request (`lifetime_secs = 0` releases the allocation).
    pub(crate) async fn refresh(&self, lifetime_secs: u32) {
        let mut tx = [0_u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut tx);
        let mut b = StunBuilder::new(MSG_REFRESH_REQUEST, tx);
        b.add_u32(ATTR_LIFETIME, lifetime_secs);
        b.add_attr(ATTR_USERNAME, self.username.as_bytes());
        b.add_attr(ATTR_REALM, self.realm.as_bytes());
        b.add_attr(ATTR_NONCE, self.nonce.as_bytes());
        let pkt = b.finish_signed(&self.key);
        let _ = self.socket.send_to(&pkt, self.server_addr).await;
    }

    fn build_create_permission(&self, peer_ip: IpAddr) -> Vec<u8> {
        let mut tx = [0_u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut tx);
        let mut b = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx);
        b.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(peer_ip, 0));
        b.add_attr(ATTR_USERNAME, self.username.as_bytes());
        b.add_attr(ATTR_REALM, self.realm.as_bytes());
        b.add_attr(ATTR_NONCE, self.nonce.as_bytes());
        b.finish_signed(&self.key)
    }
}

async fn allocate_one(
    host: &str,
    port: u16,
    username: &str,
    credential: &str,
    budget: Duration,
) -> Option<TurnClient> {
    let deadline = Instant::now() + budget;
    let rem = deadline.saturating_duration_since(Instant::now());
    let server_addr = timeout(rem, tokio::net::lookup_host((host, port)))
        .await
        .ok()?
        .ok()?
        .next()?;

    let bind_addr: SocketAddr = match server_addr.ip() {
        IpAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        IpAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    };
    let socket = Arc::new(UdpSocket::bind(bind_addr).await.ok()?);
    let local_addr = socket.local_addr().ok()?;

    // Step 1: Unauthenticated Allocate -> expect 401 with REALM + NONCE
    let mut tx1 = [0_u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut tx1);
    let mut req1 = StunBuilder::new(MSG_ALLOCATE_REQUEST, tx1);
    req1.add_attr(ATTR_REQUESTED_TRANSPORT, &[PROTO_UDP, 0, 0, 0]);
    let pkt1 = req1.finish();

    let (realm, nonce) = send_and_wait(&socket, server_addr, &pkt1, tx1, deadline, |kind, body, tx| {
        if kind == MSG_ALLOCATE_ERROR {
            let attrs = parse_attrs(body, tx);
            if attrs.error_code == Some(401) {
                let realm = attrs.realm.unwrap_or(TURN_REALM).to_string();
                let nonce = attrs.nonce?.to_string();
                return Some((realm, nonce));
            }
        }
        None
    })
    .await?;

    // Step 2: Authenticated Allocate with long-term key
    let key = long_term_key(username, &realm, credential);
    let mut tx2 = [0_u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut tx2);
    let mut req2 = StunBuilder::new(MSG_ALLOCATE_REQUEST, tx2);
    req2.add_attr(ATTR_REQUESTED_TRANSPORT, &[PROTO_UDP, 0, 0, 0]);
    req2.add_u32(ATTR_LIFETIME, DEFAULT_LIFETIME_SECS);
    req2.add_attr(ATTR_USERNAME, username.as_bytes());
    req2.add_attr(ATTR_REALM, realm.as_bytes());
    req2.add_attr(ATTR_NONCE, nonce.as_bytes());
    let pkt2 = req2.finish_signed(&key);

    let (relayed_addr, mapped_addr, lifetime_secs) =
        send_and_wait(&socket, server_addr, &pkt2, tx2, deadline, |kind, body, tx| {
            if kind == MSG_ALLOCATE_SUCCESS {
                let attrs = parse_attrs(body, tx);
                let relayed = attrs.relayed_addr?;
                let lifetime = attrs.lifetime.unwrap_or(DEFAULT_LIFETIME_SECS);
                return Some((relayed, attrs.mapped_addr, lifetime));
            }
            None
        })
        .await?;

    Some(TurnClient {
        socket,
        local_addr,
        server_addr,
        relayed_addr,
        mapped_addr,
        username: username.to_string(),
        realm,
        nonce,
        key,
        lifetime_secs,
        permitted_ips: HashMap::new(),
    })
}

async fn send_and_wait<T>(
    socket: &UdpSocket,
    server_addr: SocketAddr,
    packet: &[u8],
    expected_tx: [u8; 12],
    deadline: Instant,
    mut parse: impl FnMut(u16, &[u8], &[u8; 12]) -> Option<T>,
) -> Option<T> {
    let mut buf = [0_u8; 2048];
    for attempt in 0..2 {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return None;
        }
        socket.send_to(packet, server_addr).await.ok()?;
        let wait = rem.min(Duration::from_millis(if attempt == 0 { 250 } else { 400 }));
        let step_deadline = Instant::now() + wait;
        loop {
            let step_rem = step_deadline.saturating_duration_since(Instant::now());
            if step_rem.is_zero() {
                break;
            }
            match timeout(step_rem, socket.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) if src == server_addr => {
                    if let Some((kind, tx, body)) = parse_stun_header(&buf[..n]) {
                        if tx == expected_tx {
                            if let Some(res) = parse(kind, body, &tx) {
                                return Some(res);
                            }
                            return None;
                        }
                    }
                }
                Ok(Ok(_)) => continue,
                _ => break,
            }
        }
    }
    None
}

/// Parses `turn:<host>:<port>?transport=udp` (or `turn::<port>?transport=udp`,
/// substituting the relay URL host for self-hosted relays).
pub(crate) fn parse_turn_udp_url(url: &str, relay_url: Option<&str>) -> Option<(String, u16)> {
    let rest = url.strip_prefix("turn:")?;
    let (hostport, query) = match rest.split_once('?') {
        Some((hp, q)) => (hp, Some(q)),
        None => (rest, None),
    };
    if let Some(q) = query {
        if q.split('&')
            .any(|kv| kv.eq_ignore_ascii_case("transport=tcp"))
        {
            return None;
        }
    }
    let (raw_host, port) = if let Some(bracketed) = hostport.strip_prefix('[') {
        let (h, tail) = bracketed.split_once(']')?;
        let p = tail
            .strip_prefix(':')
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(chariox_relay::stun::DEFAULT_PORT);
        (h.to_string(), p)
    } else if let Some((h, p_str)) = hostport.rsplit_once(':') {
        let p = p_str.parse::<u16>().ok()?;
        (h.to_string(), p)
    } else {
        (hostport.to_string(), chariox_relay::stun::DEFAULT_PORT)
    };
    let host = if raw_host.is_empty() {
        extract_relay_host(relay_url?)?
    } else {
        raw_host
    };
    if host.is_empty() || port == 0 {
        return None;
    }
    Some((host, port))
}

fn extract_relay_host(relay_url: &str) -> Option<String> {
    let without_scheme = relay_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(relay_url);
    let authority = without_scheme.split('/').next()?;
    let hostport = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    if let Some(bracketed) = hostport.strip_prefix('[') {
        let (h, _) = bracketed.split_once(']')?;
        return Some(h.to_string());
    }
    Some(
        hostport
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(hostport)
            .to_string(),
    )
}

/// Extracts candidate IP addresses from an SDP offer/answer so TURN permissions
/// can be primed before peer ICE connectivity checks arrive.
pub(crate) fn extract_sdp_candidate_ips(sdp: &str) -> Vec<IpAddr> {
    let mut out = Vec::new();
    for line in sdp.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("a=candidate:") else {
            continue;
        };
        // RFC 5245: foundation component transport priority connection-address port typ ...
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() >= 6 {
            if let Ok(ip) = parts[4].parse::<IpAddr>() {
                if !out.contains(&ip) {
                    out.push(ip);
                }
            }
        }
    }
    out
}
