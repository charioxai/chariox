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
    ATTR_REALM, ATTR_REQUESTED_TRANSPORT, ATTR_USERNAME, ATTR_XOR_PEER_ADDRESS, MSG_ALLOCATE_ERROR,
    MSG_ALLOCATE_REQUEST, MSG_ALLOCATE_SUCCESS, MSG_CREATE_PERMISSION_ERROR,
    MSG_CREATE_PERMISSION_REQUEST, MSG_CREATE_PERMISSION_SUCCESS, MSG_DATA_INDICATION,
    MSG_REFRESH_ERROR, MSG_REFRESH_REQUEST, MSG_REFRESH_SUCCESS, TURN_REALM,
};
use rand::RngCore;
use tokio::net::UdpSocket;
use tokio::time::timeout;

const PROTO_UDP: u8 = 17;
const DEFAULT_LIFETIME_SECS: u32 = 600;
const PERMISSION_REFRESH_SECS: u64 = 240;
const PERMISSION_RETRY_MIN_INTERVAL: Duration = Duration::from_millis(1_500);
const PENDING_OP_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
enum PendingTurnOp {
    CreatePermission(IpAddr),
    Refresh(u32),
}

pub(crate) struct TurnClient {
    socket: Arc<UdpSocket>,
    local_addr: SocketAddr,
    server_addr: SocketAddr,
    relayed_addr: SocketAddr,
    username: String,
    realm: String,
    nonce: String,
    key: [u8; 16],
    lifetime_secs: u32,
    credential_expires_at_ms: Option<u64>,
    /// Only populated upon `CreatePermissionSuccess` acknowledgement.
    permitted_ips: HashMap<IpAddr, Instant>,
    /// Rate-limits unconfirmed `CreatePermission` sends while awaiting server ack.
    pending_perm_sent: HashMap<IpAddr, Instant>,
    /// Tracks in-flight control transactions so `438 Stale Nonce` can rotate nonce
    /// and retry the exact failed operation automatically.
    pending_ops: HashMap<[u8; 12], (PendingTurnOp, Instant, u8)>,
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
                if let Some(mut client) =
                    allocate_one(&host, port, username, credential, remaining).await
                {
                    client.credential_expires_at_ms = server.expires_at_ms;
                    return Some(client);
                }
            }
        }
        None
    }

    pub(crate) fn socket(&self) -> Arc<UdpSocket> {
        Arc::clone(&self.socket)
    }

    pub(crate) fn credential_expires_at_ms(&self) -> Option<u64> {
        self.credential_expires_at_ms
    }

    #[cfg(test)]
    pub(crate) fn username(&self) -> &str {
        &self.username
    }

    #[cfg(test)]
    pub(crate) fn realm(&self) -> &str {
        &self.realm
    }

    #[cfg(test)]
    pub(crate) fn nonce(&self) -> &str {
        &self.nonce
    }

    #[cfg(test)]
    pub(crate) fn key(&self) -> [u8; 16] {
        self.key
    }

    #[cfg(test)]
    pub(crate) async fn confirm_permission(&mut self, peer_ip: IpAddr) -> bool {
        self.ensure_permission(peer_ip).await;
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut buf = [0_u8; 2048];
        while !self.permitted_ips.contains_key(&peer_ip) {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            match timeout(rem, self.socket.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) if src == self.server_addr => {
                    let _ = self.handle_packet(&buf[..n]).await;
                }
                _ => return false,
            }
        }
        true
    }

    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub(crate) fn relayed_addr(&self) -> SocketAddr {
        self.relayed_addr
    }

    pub(crate) fn server_addr(&self) -> SocketAddr {
        self.server_addr
    }

    pub(crate) fn refresh_interval(&self) -> Duration {
        Duration::from_secs(u64::from((self.lifetime_secs / 2).max(30)))
    }

    /// Ensures a TURN permission exists for `peer_ip` (refreshed every 240 s).
    /// Permissions are marked confirmed ONLY after `CreatePermissionSuccess`.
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
        if let Some(sent_at) = self.pending_perm_sent.get(&peer_ip) {
            if now.duration_since(*sent_at) < PERMISSION_RETRY_MIN_INTERVAL {
                return;
            }
        }
        self.pending_perm_sent.insert(peer_ip, now);
        self.send_create_permission(peer_ip, 0).await;
    }

    async fn send_create_permission(&mut self, peer_ip: IpAddr, retries: u8) {
        let now = Instant::now();
        self.prune_pending_ops(now);
        let (tx, pkt) = self.build_create_permission(peer_ip);
        self.pending_ops
            .insert(tx, (PendingTurnOp::CreatePermission(peer_ip), now, retries));
        let _ = self.socket.send_to(&pkt, self.server_addr).await;
    }

    async fn send_refresh(&mut self, lifetime_secs: u32, retries: u8) {
        let now = Instant::now();
        self.prune_pending_ops(now);
        let mut tx = [0_u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut tx);
        let mut b = StunBuilder::new(MSG_REFRESH_REQUEST, tx);
        b.add_u32(ATTR_LIFETIME, lifetime_secs);
        b.add_attr(ATTR_USERNAME, self.username.as_bytes());
        b.add_attr(ATTR_REALM, self.realm.as_bytes());
        b.add_attr(ATTR_NONCE, self.nonce.as_bytes());
        let pkt = b.finish_signed(&self.key);
        if lifetime_secs > 0 {
            self.pending_ops
                .insert(tx, (PendingTurnOp::Refresh(lifetime_secs), now, retries));
        }
        let _ = self.socket.send_to(&pkt, self.server_addr).await;
    }

    fn prune_pending_ops(&mut self, now: Instant) {
        self.pending_ops
            .retain(|_, (_, at, _)| now.duration_since(*at) < PENDING_OP_TTL);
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
        let deadline = Instant::now() + Duration::from_millis(200);
        let mut acks = 0usize;
        while acks < expected {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match timeout(rem, self.socket.recv_from(&mut buf)).await {
                Ok(Ok((n, src))) if src == self.server_addr => {
                    let kind = parse_stun_header(&buf[..n]).map(|(k, _, _)| k);
                    let _ = self.handle_packet(&buf[..n]).await;
                    if kind == Some(MSG_CREATE_PERMISSION_SUCCESS) {
                        acks += 1;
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

    /// Processes an inbound TURN packet received from `self.server_addr`.
    /// - Returns `Some((peer_addr, payload))` for `DataIndication` datagrams.
    /// - Marks permissions confirmed ONLY on `CreatePermissionSuccess`.
    /// - On `438 Stale Nonce` for `CreatePermission` or `Refresh`, rotates the
    ///   client nonce and immediately retries the failed request.
    pub(crate) async fn handle_packet(&mut self, packet: &[u8]) -> Option<(SocketAddr, Vec<u8>)> {
        let (kind, tx, body) = parse_stun_header(packet)?;
        match kind {
            MSG_DATA_INDICATION => {
                let attrs = parse_attrs(body, &tx);
                let peer = attrs.peer_addrs.first().copied()?;
                let data = attrs.data?;
                Some((peer, data.to_vec()))
            }
            MSG_CREATE_PERMISSION_SUCCESS => {
                if let Some((PendingTurnOp::CreatePermission(ip), _, _)) =
                    self.pending_ops.remove(&tx)
                {
                    self.permitted_ips.insert(ip, Instant::now());
                    self.pending_perm_sent.remove(&ip);
                }
                None
            }
            MSG_REFRESH_SUCCESS => {
                self.pending_ops.remove(&tx);
                None
            }
            MSG_CREATE_PERMISSION_ERROR | MSG_REFRESH_ERROR => {
                let attrs = parse_attrs(body, &tx);
                let pending = self.pending_ops.remove(&tx);
                if attrs.error_code == Some(438) {
                    if let Some(nonce) = attrs.nonce {
                        self.nonce = nonce.to_string();
                        if let Some((op, _, retries)) = pending {
                            if retries < 2 {
                                match op {
                                    PendingTurnOp::CreatePermission(ip) => {
                                        self.send_create_permission(ip, retries + 1).await;
                                    }
                                    PendingTurnOp::Refresh(lifetime_secs) => {
                                        self.send_refresh(lifetime_secs, retries + 1).await;
                                    }
                                }
                            }
                        }
                    }
                } else if let Some((PendingTurnOp::CreatePermission(ip), _, _)) = pending {
                    self.pending_perm_sent.remove(&ip);
                }
                None
            }
            _ => None,
        }
    }

    /// Sends a TURN `Refresh` request (`lifetime_secs = 0` releases the allocation).
    pub(crate) async fn refresh(&mut self, lifetime_secs: u32) {
        self.send_refresh(lifetime_secs, 0).await;
    }

    /// Releases the TURN allocation by sending `Refresh(lifetime=0)` and
    /// waiting up to `budget` for a correlated `RefreshSuccess` (or `437
    /// Allocation Mismatch`), retransmitting the SAME transaction ID on UDP
    /// timeout so delayed replies stay eligible within `budget`, and starting a
    /// new transaction ID when rotating nonce on `438 Stale Nonce`. Caller must
    /// stop any other reader task on `self.socket()` before invoking this method.
    pub(crate) async fn close_allocation(&mut self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        let mut buf = [0_u8; 2048];
        let build_packet = |username: &str, realm: &str, nonce: &str, key: &[u8; 16]| {
            let mut tx = [0_u8; 12];
            rand::rngs::OsRng.fill_bytes(&mut tx);
            let mut b = StunBuilder::new(MSG_REFRESH_REQUEST, tx);
            b.add_u32(ATTR_LIFETIME, 0);
            b.add_attr(ATTR_USERNAME, username.as_bytes());
            b.add_attr(ATTR_REALM, realm.as_bytes());
            b.add_attr(ATTR_NONCE, nonce.as_bytes());
            (tx, b.finish_signed(key))
        };
        let (mut tx, mut pkt) = build_packet(&self.username, &self.realm, &self.nonce, &self.key);
        let mut nonce_rotations = 0u8;
        for attempt in 0..4 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            if self.socket.send_to(&pkt, self.server_addr).await.is_err() {
                return false;
            }
            let step_budget = rem.min(Duration::from_millis(if attempt == 0 { 120 } else { 150 }));
            let step_deadline = Instant::now() + step_budget;
            loop {
                let step_rem = step_deadline.saturating_duration_since(Instant::now());
                if step_rem.is_zero() {
                    break;
                }
                match timeout(step_rem, self.socket.recv_from(&mut buf)).await {
                    Ok(Ok((n, src))) if src == self.server_addr => {
                        let Some((kind, rx_tx, body)) = parse_stun_header(&buf[..n]) else {
                            continue;
                        };
                        if rx_tx != tx {
                            continue;
                        }
                        if kind == MSG_REFRESH_SUCCESS {
                            return true;
                        }
                        if kind == MSG_REFRESH_ERROR {
                            let attrs = parse_attrs(body, &rx_tx);
                            match attrs.error_code {
                                Some(437) => return true,
                                Some(438) if nonce_rotations < 2 => {
                                    if let Some(fresh_nonce) = attrs.nonce {
                                        nonce_rotations += 1;
                                        self.nonce = fresh_nonce.to_string();
                                        if let Some(fresh_realm) = attrs.realm {
                                            if fresh_realm != self.realm {
                                                self.realm = fresh_realm.to_string();
                                            }
                                        }
                                        (tx, pkt) = build_packet(
                                            &self.username,
                                            &self.realm,
                                            &self.nonce,
                                            &self.key,
                                        );
                                        break;
                                    }
                                    return false;
                                }
                                _ => return false,
                            }
                        }
                    }
                    Ok(Ok(_)) => continue,
                    _ => break,
                }
            }
        }
        false
    }

    fn build_create_permission(&self, peer_ip: IpAddr) -> ([u8; 12], Vec<u8>) {
        let mut tx = [0_u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut tx);
        let mut b = StunBuilder::new(MSG_CREATE_PERMISSION_REQUEST, tx);
        b.add_xor_addr(ATTR_XOR_PEER_ADDRESS, SocketAddr::new(peer_ip, 0));
        b.add_attr(ATTR_USERNAME, self.username.as_bytes());
        b.add_attr(ATTR_REALM, self.realm.as_bytes());
        b.add_attr(ATTR_NONCE, self.nonce.as_bytes());
        (tx, b.finish_signed(&self.key))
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

    let (realm, nonce) = send_and_wait(
        &socket,
        server_addr,
        &pkt1,
        tx1,
        deadline,
        |kind, body, tx| {
            if kind == MSG_ALLOCATE_ERROR {
                let attrs = parse_attrs(body, tx);
                if attrs.error_code == Some(401) {
                    let realm = attrs.realm.unwrap_or(TURN_REALM).to_string();
                    let nonce = attrs.nonce?.to_string();
                    return Some((realm, nonce));
                }
            }
            None
        },
    )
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

    let (relayed_addr, lifetime_secs) = send_and_wait(
        &socket,
        server_addr,
        &pkt2,
        tx2,
        deadline,
        |kind, body, tx| {
            if kind == MSG_ALLOCATE_SUCCESS {
                let attrs = parse_attrs(body, tx);
                let relayed = attrs.relayed_addr?;
                let lifetime = attrs.lifetime.unwrap_or(DEFAULT_LIFETIME_SECS);
                return Some((relayed, lifetime));
            }
            None
        },
    )
    .await?;

    Some(TurnClient {
        socket,
        local_addr,
        server_addr,
        relayed_addr,
        username: username.to_string(),
        realm,
        nonce,
        key,
        lifetime_secs,
        credential_expires_at_ms: None,
        permitted_ips: HashMap::new(),
        pending_perm_sent: HashMap::new(),
        pending_ops: HashMap::new(),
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

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;
    use chariox_relay::turn::{ATTR_ERROR_CODE, MSG_CREATE_PERMISSION_ERROR, MSG_REFRESH_ERROR};

    fn build_438(kind: u16, tx: [u8; 12], new_nonce: &str) -> Vec<u8> {
        let mut b = StunBuilder::new(kind, tx);
        let mut err = Vec::new();
        err.extend_from_slice(&[0, 0, 4, 38]);
        err.extend_from_slice(b"Stale Nonce");
        b.add_attr(ATTR_ERROR_CODE, &err);
        b.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
        b.add_attr(ATTR_NONCE, new_nonce.as_bytes());
        b.finish()
    }

    #[tokio::test]
    async fn turn_client_rotates_stale_nonce_retries_and_confirms_permission_only_on_success() {
        let mock_server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = mock_server.local_addr().unwrap();
        let client_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let local_addr = client_sock.local_addr().unwrap();
        let key = long_term_key("u1", TURN_REALM, "c1");
        let mut tc = TurnClient {
            socket: client_sock,
            local_addr,
            server_addr,
            relayed_addr: server_addr,
            username: "u1".to_string(),
            realm: TURN_REALM.to_string(),
            nonce: "expired-nonce-1".to_string(),
            key,
            lifetime_secs: 600,
            credential_expires_at_ms: None,
            permitted_ips: HashMap::new(),
            pending_perm_sent: HashMap::new(),
            pending_ops: HashMap::new(),
        };

        let peer_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));
        tc.ensure_permission(peer_ip).await;
        // Must NOT be marked permitted before CreatePermissionSuccess!
        assert!(!tc.permitted_ips.contains_key(&peer_ip));

        // 1. Mock server receives initial CreatePermission with stale nonce and answers 438.
        let mut buf = [0_u8; 1500];
        let (n1, _) = mock_server.recv_from(&mut buf).await.unwrap();
        let (k1, tx1, body1) = parse_stun_header(&buf[..n1]).unwrap();
        assert_eq!(k1, MSG_CREATE_PERMISSION_REQUEST);
        assert_eq!(parse_attrs(body1, &tx1).nonce, Some("expired-nonce-1"));

        let err_438 = build_438(MSG_CREATE_PERMISSION_ERROR, tx1, "fresh-nonce-2");
        assert!(tc.handle_packet(&err_438).await.is_none());
        // Still NOT marked permitted on 438, nonce rotated, and retry sent automatically!
        assert!(!tc.permitted_ips.contains_key(&peer_ip));
        assert_eq!(tc.nonce, "fresh-nonce-2");

        // 2. Mock server receives the automatic retry signed with fresh-nonce-2 and answers Success.
        let (n2, _) = mock_server.recv_from(&mut buf).await.unwrap();
        let (k2, tx2, body2) = parse_stun_header(&buf[..n2]).unwrap();
        assert_eq!(k2, MSG_CREATE_PERMISSION_REQUEST);
        assert_eq!(parse_attrs(body2, &tx2).nonce, Some("fresh-nonce-2"));

        let ok_perm = StunBuilder::new(MSG_CREATE_PERMISSION_SUCCESS, tx2).finish_signed(&key);
        assert!(tc.handle_packet(&ok_perm).await.is_none());
        assert!(
            tc.permitted_ips.contains_key(&peer_ip),
            "permission must be recorded after CreatePermissionSuccess"
        );

        // 3. Refresh with stale nonce rotates nonce and retries automatically.
        tc.refresh(600).await;
        let (n3, _) = mock_server.recv_from(&mut buf).await.unwrap();
        let (k3, tx3, body3) = parse_stun_header(&buf[..n3]).unwrap();
        assert_eq!(k3, MSG_REFRESH_REQUEST);
        assert_eq!(parse_attrs(body3, &tx3).nonce, Some("fresh-nonce-2"));

        let ref_438 = build_438(MSG_REFRESH_ERROR, tx3, "fresh-nonce-3");
        assert!(tc.handle_packet(&ref_438).await.is_none());
        assert_eq!(tc.nonce, "fresh-nonce-3");

        let (n4, _) = mock_server.recv_from(&mut buf).await.unwrap();
        let (k4, tx4, body4) = parse_stun_header(&buf[..n4]).unwrap();
        assert_eq!(k4, MSG_REFRESH_REQUEST);
        assert_eq!(parse_attrs(body4, &tx4).nonce, Some("fresh-nonce-3"));

        let ok_ref = StunBuilder::new(MSG_REFRESH_SUCCESS, tx4).finish_signed(&key);
        assert!(tc.handle_packet(&ok_ref).await.is_none());
        assert!(tc.pending_ops.is_empty());
    }

    #[tokio::test]
    async fn turn_client_close_allocation_retries_on_drop_and_438_stale_nonce() {
        let mock_server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = mock_server.local_addr().unwrap();
        let client_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let local_addr = client_sock.local_addr().unwrap();
        let key = long_term_key("u-rel", TURN_REALM, "c-rel");
        let mut tc = TurnClient {
            socket: client_sock,
            local_addr,
            server_addr,
            relayed_addr: server_addr,
            username: "u-rel".to_string(),
            realm: TURN_REALM.to_string(),
            nonce: "stale-close-nonce".to_string(),
            key,
            lifetime_secs: 600,
            credential_expires_at_ms: None,
            permitted_ips: HashMap::new(),
            pending_perm_sent: HashMap::new(),
            pending_ops: HashMap::new(),
        };

        let server_task = tokio::spawn(async move {
            let mut buf = [0_u8; 1500];
            let step_timeout = Duration::from_secs(1);
            // Attempt 1: drop packet silently (simulate UDP loss)
            let (n1, from1) = timeout(step_timeout, mock_server.recv_from(&mut buf))
                .await
                .expect("missing attempt 1 Refresh(0) packet")
                .unwrap();
            let (k1, tx1, body1) = parse_stun_header(&buf[..n1]).unwrap();
            assert_eq!(k1, MSG_REFRESH_REQUEST);
            assert_eq!(parse_attrs(body1, &tx1).lifetime, Some(0));

            // Attempt 2: reply 438 Stale Nonce with fresh nonce
            let (n2, from2) = timeout(step_timeout, mock_server.recv_from(&mut buf))
                .await
                .expect("missing attempt 2 retransmit Refresh(0) packet")
                .unwrap();
            assert_eq!(from1, from2);
            let (k2, tx2, body2) = parse_stun_header(&buf[..n2]).unwrap();
            assert_eq!(k2, MSG_REFRESH_REQUEST);
            assert_eq!(parse_attrs(body2, &tx2).nonce, Some("stale-close-nonce"));
            let err_438 = build_438(MSG_REFRESH_ERROR, tx2, "fresh-close-nonce");
            mock_server.send_to(&err_438, from2).await.unwrap();

            // Attempt 3: must carry fresh-close-nonce and lifetime=0 -> answer RefreshSuccess
            let (n3, from3) = timeout(step_timeout, mock_server.recv_from(&mut buf))
                .await
                .expect("missing attempt 3 fresh-nonce Refresh(0) packet after 438")
                .unwrap();
            let (k3, tx3, body3) = parse_stun_header(&buf[..n3]).unwrap();
            assert_eq!(k3, MSG_REFRESH_REQUEST);
            let a3 = parse_attrs(body3, &tx3);
            assert_eq!(a3.lifetime, Some(0));
            assert_eq!(a3.nonce, Some("fresh-close-nonce"));
            let mut ok = StunBuilder::new(MSG_REFRESH_SUCCESS, tx3);
            ok.add_u32(ATTR_LIFETIME, 0);
            mock_server
                .send_to(&ok.finish_signed(&key), from3)
                .await
                .unwrap();
        });

        let released = tc.close_allocation(Duration::from_millis(800)).await;
        timeout(Duration::from_secs(2), server_task)
            .await
            .expect("mock TURN server task timed out")
            .unwrap();
        assert!(
            released,
            "close_allocation must confirm RefreshSuccess after drop + 438"
        );
        assert_eq!(tc.nonce, "fresh-close-nonce");
    }

    #[tokio::test]
    async fn turn_client_close_allocation_handles_delayed_438_past_first_retransmit() {
        let mock_server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = mock_server.local_addr().unwrap();
        let client_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let local_addr = client_sock.local_addr().unwrap();
        let key = long_term_key("u-dly", TURN_REALM, "c-dly");
        let mut tc = TurnClient {
            socket: client_sock,
            local_addr,
            server_addr,
            relayed_addr: server_addr,
            username: "u-dly".to_string(),
            realm: TURN_REALM.to_string(),
            nonce: "stale-delayed-nonce".to_string(),
            key,
            lifetime_secs: 600,
            credential_expires_at_ms: None,
            permitted_ips: HashMap::new(),
            pending_perm_sent: HashMap::new(),
            pending_ops: HashMap::new(),
        };

        let server_task = tokio::spawn(async move {
            let mut buf = [0_u8; 1500];
            let step_timeout = Duration::from_secs(1);
            // Receive attempt 1 (tx1), do NOT reply immediately (simulating a 170ms RTT
            // that exceeds the 120ms first retry interval).
            let (n1, from1) = timeout(step_timeout, mock_server.recv_from(&mut buf))
                .await
                .expect("missing attempt 1 Refresh(0) packet")
                .unwrap();
            let (k1, tx1, _) = parse_stun_header(&buf[..n1]).unwrap();
            assert_eq!(k1, MSG_REFRESH_REQUEST);

            // Receive timeout retransmit attempt 2: MUST carry the exact same tx1!
            let (n2, from2) = timeout(step_timeout, mock_server.recv_from(&mut buf))
                .await
                .expect("missing attempt 2 timeout retransmit Refresh(0) packet")
                .unwrap();
            let (k2, tx2, _) = parse_stun_header(&buf[..n2]).unwrap();
            assert_eq!(k2, MSG_REFRESH_REQUEST);
            assert_eq!(
                tx2, tx1,
                "timeout retransmit must keep the same transaction id"
            );

            // Now deliver the delayed 438 Stale Nonce replying to tx1 during attempt 2's wait!
            let err_438 = build_438(MSG_REFRESH_ERROR, tx1, "fresh-delayed-nonce");
            mock_server.send_to(&err_438, from1).await.unwrap();
            let _ = from2;

            // Client must accept the delayed 438, rotate nonce, start a NEW tx3, and resend Refresh(0)!
            let (n3, from3) = timeout(step_timeout, mock_server.recv_from(&mut buf))
                .await
                .expect("missing attempt 3 fresh-nonce Refresh(0) packet after delayed 438")
                .unwrap();
            let (k3, tx3, body3) = parse_stun_header(&buf[..n3]).unwrap();
            assert_eq!(k3, MSG_REFRESH_REQUEST);
            assert_ne!(
                tx3, tx1,
                "fresh-nonce retry after 438 must use a new transaction id"
            );
            let a3 = parse_attrs(body3, &tx3);
            assert_eq!(a3.lifetime, Some(0));
            assert_eq!(a3.nonce, Some("fresh-delayed-nonce"));
            let mut ok = StunBuilder::new(MSG_REFRESH_SUCCESS, tx3);
            ok.add_u32(ATTR_LIFETIME, 0);
            mock_server
                .send_to(&ok.finish_signed(&key), from3)
                .await
                .unwrap();
        });

        let released = tc.close_allocation(Duration::from_millis(500)).await;
        timeout(Duration::from_secs(2), server_task)
            .await
            .expect("mock TURN server task timed out")
            .unwrap();
        assert!(
            released,
            "delayed 438 reply arriving during retransmit must succeed within budget"
        );
        assert_eq!(tc.nonce, "fresh-delayed-nonce");
    }

    #[tokio::test]
    async fn turn_client_close_allocation_removes_live_allocation_on_real_relay() {
        use chariox_relay::auth::RelayRevocationRegistry;
        use chariox_relay::meter::UsageMeter;
        use chariox_relay::turn::{serve, TurnConfig, TurnService};

        let server_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server_sock.local_addr().unwrap();
        let turn = TurnService::new(
            TurnConfig {
                public_host: Some("127.0.0.1".into()),
                stun_port: server_addr.port(),
                bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                external_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port_range: (53600, 53699),
                allow_loopback_peers: true,
            },
            UsageMeter::default(),
            RelayRevocationRegistry::new(),
        );
        let task = tokio::spawn(serve(server_sock, Arc::clone(&turn)));
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let ice = turn.admit_session(
            "realm-close",
            Some("k1"),
            "127.0.0.1:48001".parse().unwrap(),
            "cli-close",
            None,
            None,
            now_ms + 60_000,
            false,
        );
        let mut tc = TurnClient::allocate(&ice, None, Duration::from_secs(2))
            .await
            .expect("TURN allocation must succeed");
        assert!(tc.credential_expires_at_ms().is_some());

        // Confirmed release removes the allocation on the real relay.
        assert!(tc.close_allocation(Duration::from_millis(600)).await);

        // Sending a follow-up Refresh(300) from the same socket MUST receive 437 Allocation Mismatch!
        let tx = *b"after-rel-01";
        let mut req = StunBuilder::new(MSG_REFRESH_REQUEST, tx);
        req.add_u32(ATTR_LIFETIME, 300);
        req.add_attr(ATTR_USERNAME, tc.username.as_bytes());
        req.add_attr(ATTR_REALM, tc.realm.as_bytes());
        req.add_attr(ATTR_NONCE, tc.nonce.as_bytes());
        tc.socket
            .send_to(&req.finish_signed(&tc.key), server_addr)
            .await
            .unwrap();
        let mut buf = [0_u8; 1024];
        let (n, _) = timeout(Duration::from_secs(1), tc.socket.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let (kind, rx_tx, body) = parse_stun_header(&buf[..n]).unwrap();
        assert_eq!(kind, MSG_REFRESH_ERROR);
        assert_eq!(
            parse_attrs(body, &rx_tx).error_code,
            Some(437),
            "relay must have deleted the allocation on close_allocation"
        );
        task.abort();
    }
}
