//! Step 6B: Automatic router port mapping (PCP, NAT-PMP, UPnP IGD) for the
//! kernel's direct UDP socket(s).
//!
//! Safety invariants:
//! - Maps ONLY the exact local UDP port bound by `RtcEndpoint`.
//! - Never maps TCP ports or any port belonging to another service.
//! - Runs in the background (never blocks grant issuance when mapping is off).
//! - Renews active mappings before expiry and deletes them on kernel stop.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::RngCore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::time::timeout;

const DEFAULT_LIFETIME_SECS: u32 = 3600;
const PCP_NATPMP_PORT: u16 = 5351;
const PROTO_TIMEOUT: Duration = Duration::from_millis(400);
const UPNP_HTTP_TIMEOUT: Duration = Duration::from_millis(600);
const UPNP_SSDP_MULTICAST: &str = "239.255.255.250:1900";

const DISABLE_ENV: &str = "CHARIOX_KERNEL_PORT_MAPPING_DISABLE";
const GATEWAY_ENV: &str = "CHARIOX_KERNEL_PORT_MAPPING_GATEWAY";
const UPNP_SSDP_ENV: &str = "CHARIOX_KERNEL_UPNP_SSDP_ADDR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MappingProtocol {
    Pcp,
    NatPmp,
    UpnpIgd,
}

#[derive(Debug, Clone)]
enum ProtocolHandle {
    Pcp {
        router: SocketAddr,
        nonce: [u8; 12],
    },
    NatPmp {
        router: SocketAddr,
    },
    UpnpIgd {
        gateway_ip: Ipv4Addr,
        control_url: String,
        service_type: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct ActivePortMapping {
    pub protocol: MappingProtocol,
    pub local: SocketAddr,
    pub external: SocketAddr,
    pub lifetime_secs: u32,
    pub renewed_at: Instant,
    handle: ProtocolHandle,
}

#[derive(Default)]
struct MapperState {
    mappings: Vec<ActivePortMapping>,
    shutdown_tx: Option<watch::Sender<bool>>,
}

/// Owns router port mappings strictly for `RtcEndpoint`'s bound UDP sockets.
#[derive(Default)]
pub(crate) struct PortMapper {
    state: Arc<Mutex<MapperState>>,
}

impl PortMapper {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Returns currently mapped `(external_addr, local_base_addr)` pairs for SDP candidates.
    pub(crate) fn mapped_candidates(&self) -> Vec<(SocketAddr, SocketAddr)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .mappings
            .iter()
            .filter(|m| m.external != m.local)
            .map(|m| (m.external, m.local))
            .collect()
    }

    /// Starts (or refreshes) background port mapping + renewal for `local_addrs`.
    /// Only IPv4 unicast UDP sockets are mapped; IPv6 addresses are offered
    /// directly as host candidates without NAT mapping.
    pub(crate) fn ensure_mapped(&self, local_addrs: Vec<SocketAddr>) {
        if std::env::var(DISABLE_ENV)
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
        {
            return;
        }
        let v4_addrs: Vec<SocketAddrV4> = local_addrs
            .into_iter()
            .filter_map(|addr| match addr {
                SocketAddr::V4(v4) if !v4.ip().is_loopback() && v4.port() != 0 => Some(v4),
                _ => None,
            })
            .collect();
        if v4_addrs.is_empty() {
            return;
        }
        let already_mapped = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            !guard.mappings.is_empty()
                && v4_addrs
                    .iter()
                    .all(|a| guard.mappings.iter().any(|m| m.local == SocketAddr::V4(*a)))
        };
        if already_mapped {
            return;
        }
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old_tx) = guard.shutdown_tx.replace(shutdown_tx) {
                let _ = old_tx.send(true);
            }
        }
        let state = Arc::clone(&self.state);
        tokio::spawn(async move {
            let gateway = resolve_gateway();
            let ssdp = resolve_ssdp_addr();
            let mut active = Vec::new();
            for local_v4 in v4_addrs {
                if *shutdown_rx.borrow() {
                    break;
                }
                if let Some(mapping) =
                    request_mapping(local_v4, gateway, ssdp, DEFAULT_LIFETIME_SECS).await
                {
                    crate::logging::info_with_fields(
                        "daemon.port_mapping",
                        "mapped kernel direct UDP socket via router",
                        serde_json::json!({
                            "protocol": format!("{:?}", mapping.protocol),
                            "local": mapping.local.to_string(),
                            "external": mapping.external.to_string(),
                            "lifetime_secs": mapping.lifetime_secs,
                        }),
                    );
                    active.push(mapping);
                }
            }
            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                guard.mappings = active;
            }
            // Background renewal loop before expiry
            loop {
                let next_wait = {
                    let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .mappings
                        .iter()
                        .map(|m| {
                            let half = Duration::from_secs(u64::from(m.lifetime_secs) / 2)
                                .clamp(Duration::from_secs(2), Duration::from_secs(1800));
                            half.saturating_sub(m.renewed_at.elapsed())
                        })
                        .min()
                };
                let Some(wait) = next_wait else {
                    break;
                };
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(wait) => {
                        let snapshot = {
                            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                            guard.mappings.clone()
                        };
                        let mut updated = Vec::with_capacity(snapshot.len());
                        for m in snapshot {
                            let half = Duration::from_secs(u64::from(m.lifetime_secs) / 2)
                                .clamp(Duration::from_secs(2), Duration::from_secs(1800));
                            if m.renewed_at.elapsed() + Duration::from_millis(250) >= half {
                                if let Some(renewed) = renew_mapping(&m).await {
                                    updated.push(renewed);
                                }
                            } else {
                                updated.push(m);
                            }
                        }
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.mappings = updated;
                    }
                }
            }
        });
    }

    /// Stops renewal and releases every active mapping cleanly before exit.
    pub(crate) async fn release_all(&self) {
        let mappings = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.shutdown_tx.take() {
                let _ = tx.send(true);
            }
            std::mem::take(&mut guard.mappings)
        };
        for m in mappings {
            let _ = release_mapping(&m).await;
        }
    }
}

async fn request_mapping(
    local: SocketAddrV4,
    gateway: Option<SocketAddr>,
    ssdp_addr: SocketAddr,
    lifetime_secs: u32,
) -> Option<ActivePortMapping> {
    let router = gateway?;
    if let Some(mapping) = map_pcp(local, router, lifetime_secs, None).await {
        return Some(mapping);
    }
    if let Some(mapping) = map_natpmp(local, router, lifetime_secs).await {
        return Some(mapping);
    }
    let IpAddr::V4(gateway_ip) = router.ip() else {
        return None;
    };
    map_upnp_igd(local, ssdp_addr, gateway_ip, lifetime_secs).await
}

async fn renew_mapping(mapping: &ActivePortMapping) -> Option<ActivePortMapping> {
    let SocketAddr::V4(local) = mapping.local else {
        return None;
    };
    match &mapping.handle {
        ProtocolHandle::Pcp { router, nonce, .. } => {
            map_pcp(local, *router, mapping.lifetime_secs, Some(*nonce)).await
        }
        ProtocolHandle::NatPmp { router } => {
            map_natpmp(local, *router, mapping.lifetime_secs).await
        }
        ProtocolHandle::UpnpIgd {
            gateway_ip,
            control_url,
            service_type,
        } => upnp_add_port_mapping(
            *gateway_ip,
            control_url,
            service_type,
            local,
            mapping.external.port(),
            mapping.lifetime_secs,
        )
        .await
        .then(|| ActivePortMapping {
            renewed_at: Instant::now(),
            ..mapping.clone()
        }),
    }
}

async fn release_mapping(mapping: &ActivePortMapping) -> bool {
    let SocketAddr::V4(local) = mapping.local else {
        return false;
    };
    match &mapping.handle {
        ProtocolHandle::Pcp { router, nonce, .. } => pcp_delete(local, *router, *nonce).await,
        ProtocolHandle::NatPmp { router } => natpmp_delete(local, *router).await,
        ProtocolHandle::UpnpIgd {
            gateway_ip,
            control_url,
            service_type,
        } => {
            upnp_delete_port_mapping(
                *gateway_ip,
                control_url,
                service_type,
                mapping.external.port(),
            )
            .await
        }
    }
}

// ---------------------------------------------------------------------------
// PCP (RFC 6887) — UDP MAP only
// ---------------------------------------------------------------------------

fn ipv4_mapped_v6(ip: Ipv4Addr) -> [u8; 16] {
    let o = ip.octets();
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, o[0], o[1], o[2], o[3],
    ]
}

fn parse_pcp_ip(bytes: &[u8]) -> Option<IpAddr> {
    let arr: [u8; 16] = bytes.try_into().ok()?;
    let v6 = std::net::Ipv6Addr::from(arr);
    if let Some(v4) = v6.to_ipv4_mapped() {
        Some(IpAddr::V4(v4))
    } else if !v6.is_unspecified() {
        Some(IpAddr::V6(v6))
    } else {
        None
    }
}

fn build_pcp_map_request(
    client_ip: Ipv4Addr,
    internal_port: u16,
    suggested_external_port: u16,
    lifetime_secs: u32,
    nonce: [u8; 12],
) -> [u8; 60] {
    let mut pkt = [0_u8; 60];
    pkt[0] = 2; // PCP version 2
    pkt[1] = 1; // MAP opcode (R=0)
    pkt[4..8].copy_from_slice(&lifetime_secs.to_be_bytes());
    pkt[8..24].copy_from_slice(&ipv4_mapped_v6(client_ip));
    pkt[24..36].copy_from_slice(&nonce);
    pkt[36] = 17; // UDP protocol ONLY
    pkt[40..42].copy_from_slice(&internal_port.to_be_bytes());
    pkt[42..44].copy_from_slice(&suggested_external_port.to_be_bytes());
    // Suggested external IP left as :: (let router assign)
    pkt
}

pub(crate) async fn map_pcp(
    local: SocketAddrV4,
    router: SocketAddr,
    lifetime_secs: u32,
    existing_nonce: Option<[u8; 12]>,
) -> Option<ActivePortMapping> {
    let sock = UdpSocket::bind((*local.ip(), 0))
        .await
        .or_else(|_| {
            std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| {
                s.set_nonblocking(true)?;
                UdpSocket::from_std(s)
            })
        })
        .ok()?;
    let nonce = existing_nonce.unwrap_or_else(|| {
        let mut n = [0_u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut n);
        n
    });
    let req = build_pcp_map_request(
        *local.ip(),
        local.port(),
        local.port(),
        lifetime_secs,
        nonce,
    );
    sock.send_to(&req, router).await.ok()?;
    let mut buf = [0_u8; 128];
    let (len, _) = timeout(PROTO_TIMEOUT, sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    if len < 60 || buf[0] != 2 || buf[1] != 0x81 || buf[3] != 0 {
        return None;
    }
    if buf[24..36] != nonce || buf[36] != 17 {
        return None;
    }
    let assigned_lifetime = u32::from_be_bytes(buf[4..8].try_into().ok()?);
    let internal_port = u16::from_be_bytes(buf[40..42].try_into().ok()?);
    let external_port = u16::from_be_bytes(buf[42..44].try_into().ok()?);
    let external_ip = parse_pcp_ip(&buf[44..60])?;
    if internal_port != local.port() || external_port == 0 || assigned_lifetime == 0 {
        return None;
    }
    Some(ActivePortMapping {
        protocol: MappingProtocol::Pcp,
        local: SocketAddr::V4(local),
        external: SocketAddr::new(external_ip, external_port),
        lifetime_secs: assigned_lifetime,
        renewed_at: Instant::now(),
        handle: ProtocolHandle::Pcp { router, nonce },
    })
}

async fn pcp_delete(local: SocketAddrV4, router: SocketAddr, nonce: [u8; 12]) -> bool {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
        return false;
    };
    let req = build_pcp_map_request(*local.ip(), local.port(), 0, 0, nonce);
    if sock.send_to(&req, router).await.is_err() {
        return false;
    }
    let mut buf = [0_u8; 128];
    matches!(timeout(PROTO_TIMEOUT, sock.recv_from(&mut buf)).await, Ok(Ok((len, _))) if len >= 60 && buf[0] == 2 && buf[1] == 0x81 && buf[3] == 0)
}

// ---------------------------------------------------------------------------
// NAT-PMP (RFC 6886) — UDP mapping only
// ---------------------------------------------------------------------------

pub(crate) async fn map_natpmp(
    local: SocketAddrV4,
    router: SocketAddr,
    lifetime_secs: u32,
) -> Option<ActivePortMapping> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    // Step 1: external address request (version=0, op=0)
    sock.send_to(&[0_u8, 0_u8], router).await.ok()?;
    let mut buf = [0_u8; 64];
    let (len, _) = timeout(PROTO_TIMEOUT, sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    if len < 12 || buf[0] != 0 || buf[1] != 128 || u16::from_be_bytes([buf[2], buf[3]]) != 0 {
        return None;
    }
    let ext_ip = Ipv4Addr::new(buf[8], buf[9], buf[10], buf[11]);
    if ext_ip.is_unspecified() {
        return None;
    }

    // Step 2: UDP port mapping request (version=0, op=1)
    let mut req = [0_u8; 12];
    req[0] = 0;
    req[1] = 1; // Map UDP ONLY
    req[4..6].copy_from_slice(&local.port().to_be_bytes());
    req[6..8].copy_from_slice(&local.port().to_be_bytes());
    req[8..12].copy_from_slice(&lifetime_secs.to_be_bytes());
    sock.send_to(&req, router).await.ok()?;
    let (len, _) = timeout(PROTO_TIMEOUT, sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    if len < 16 || buf[0] != 0 || buf[1] != 129 || u16::from_be_bytes([buf[2], buf[3]]) != 0 {
        return None;
    }
    let internal_port = u16::from_be_bytes([buf[8], buf[9]]);
    let external_port = u16::from_be_bytes([buf[10], buf[11]]);
    let assigned_lifetime = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]);
    if internal_port != local.port() || external_port == 0 || assigned_lifetime == 0 {
        return None;
    }
    Some(ActivePortMapping {
        protocol: MappingProtocol::NatPmp,
        local: SocketAddr::V4(local),
        external: SocketAddr::V4(SocketAddrV4::new(ext_ip, external_port)),
        lifetime_secs: assigned_lifetime,
        renewed_at: Instant::now(),
        handle: ProtocolHandle::NatPmp { router },
    })
}

async fn natpmp_delete(local: SocketAddrV4, router: SocketAddr) -> bool {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
        return false;
    };
    let mut req = [0_u8; 12];
    req[0] = 0;
    req[1] = 1; // UDP
    req[4..6].copy_from_slice(&local.port().to_be_bytes());
    // external_port = 0, lifetime = 0 deletes the mapping for internal_port
    if sock.send_to(&req, router).await.is_err() {
        return false;
    }
    let mut buf = [0_u8; 64];
    matches!(timeout(PROTO_TIMEOUT, sock.recv_from(&mut buf)).await, Ok(Ok((len, _))) if len >= 16 && buf[0] == 0 && buf[1] == 129 && u16::from_be_bytes([buf[2], buf[3]]) == 0)
}

// ---------------------------------------------------------------------------
// UPnP IGD (SSDP M-SEARCH + WANIPConnection / WANPPPConnection SOAP) — UDP only
// ---------------------------------------------------------------------------

fn validate_gateway_url(url: &url::Url, expected_gateway: Ipv4Addr) -> Option<SocketAddrV4> {
    if url.scheme() != "http" {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let ip = url.host_str()?.parse::<Ipv4Addr>().ok()?;
    if ip != expected_gateway {
        return None;
    }
    if !ip.is_private() && !ip.is_link_local() && !ip.is_loopback() {
        return None;
    }
    let port = url.port_or_known_default()?;
    if port == 0 {
        return None;
    }
    Some(SocketAddrV4::new(ip, port))
}

pub(crate) async fn map_upnp_igd(
    local: SocketAddrV4,
    ssdp_addr: SocketAddr,
    expected_gateway: Ipv4Addr,
    lifetime_secs: u32,
) -> Option<ActivePortMapping> {
    let location = ssdp_discover(ssdp_addr, expected_gateway).await?;
    let (control_url, service_type) = fetch_igd_control_url(&location, expected_gateway).await?;
    let ext_ip = upnp_get_external_ip(expected_gateway, &control_url, &service_type).await?;
    if !upnp_add_port_mapping(
        expected_gateway,
        &control_url,
        &service_type,
        local,
        local.port(),
        lifetime_secs,
    )
    .await
    {
        return None;
    }
    Some(ActivePortMapping {
        protocol: MappingProtocol::UpnpIgd,
        local: SocketAddr::V4(local),
        external: SocketAddr::V4(SocketAddrV4::new(ext_ip, local.port())),
        lifetime_secs,
        renewed_at: Instant::now(),
        handle: ProtocolHandle::UpnpIgd {
            gateway_ip: expected_gateway,
            control_url,
            service_type,
        },
    })
}

async fn ssdp_discover(ssdp_addr: SocketAddr, expected_gateway: Ipv4Addr) -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    let search = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: {}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n",
        ssdp_addr
    );
    sock.send_to(search.as_bytes(), ssdp_addr).await.ok()?;
    let mut buf = [0_u8; 2048];
    let deadline = Instant::now() + PROTO_TIMEOUT;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(Ok((len, src))) = timeout(remaining, sock.recv_from(&mut buf)).await else {
            return None;
        };
        if src.ip() != IpAddr::V4(expected_gateway) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&buf[..len]) else {
            continue;
        };
        for line in text.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("location") {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

async fn fetch_igd_control_url(
    location: &str,
    expected_gateway: Ipv4Addr,
) -> Option<(String, String)> {
    let parsed = url::Url::parse(location).ok()?;
    validate_gateway_url(&parsed, expected_gateway)?;
    let body = http_request(&parsed, expected_gateway, "GET", &[], None).await?;
    for service in [
        "urn:schemas-upnp-org:service:WANIPConnection:2",
        "urn:schemas-upnp-org:service:WANIPConnection:1",
        "urn:schemas-upnp-org:service:WANPPPConnection:1",
    ] {
        if let Some(pos) = body.find(service) {
            let tail = &body[pos..];
            if let Some(ctrl) = extract_xml_tag(tail, "controlURL") {
                let resolved = parsed.join(ctrl.trim()).ok()?;
                validate_gateway_url(&resolved, expected_gateway)?;
                return Some((resolved.to_string(), service.to_string()));
            }
        }
    }
    None
}

async fn upnp_get_external_ip(
    expected_gateway: Ipv4Addr,
    control_url: &str,
    service_type: &str,
) -> Option<Ipv4Addr> {
    let parsed = url::Url::parse(control_url).ok()?;
    let soap = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:GetExternalIPAddress xmlns:u=\"{service_type}\"/></s:Body></s:Envelope>"
    );
    let action = format!("\"{service_type}#GetExternalIPAddress\"");
    let resp = http_request(
        &parsed,
        expected_gateway,
        "POST",
        &[
            ("Content-Type", "text/xml; charset=\"utf-8\""),
            ("SOAPAction", &action),
        ],
        Some(soap.as_bytes()),
    )
    .await?;
    let ip_str = extract_xml_tag(&resp, "NewExternalIPAddress")?;
    ip_str.trim().parse::<Ipv4Addr>().ok()
}

async fn upnp_add_port_mapping(
    expected_gateway: Ipv4Addr,
    control_url: &str,
    service_type: &str,
    local: SocketAddrV4,
    external_port: u16,
    lifetime_secs: u32,
) -> bool {
    let Ok(parsed) = url::Url::parse(control_url) else {
        return false;
    };
    let soap = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:AddPortMapping xmlns:u=\"{service_type}\"><NewRemoteHost></NewRemoteHost><NewExternalPort>{external_port}</NewExternalPort><NewProtocol>UDP</NewProtocol><NewInternalPort>{}</NewInternalPort><NewInternalClient>{}</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>chariox-direct</NewPortMappingDescription><NewLeaseDuration>{lifetime_secs}</NewLeaseDuration></u:AddPortMapping></s:Body></s:Envelope>",
        local.port(),
        local.ip()
    );
    let action = format!("\"{service_type}#AddPortMapping\"");
    http_request(
        &parsed,
        expected_gateway,
        "POST",
        &[
            ("Content-Type", "text/xml; charset=\"utf-8\""),
            ("SOAPAction", &action),
        ],
        Some(soap.as_bytes()),
    )
    .await
    .is_some()
}

async fn upnp_delete_port_mapping(
    expected_gateway: Ipv4Addr,
    control_url: &str,
    service_type: &str,
    external_port: u16,
) -> bool {
    let Ok(parsed) = url::Url::parse(control_url) else {
        return false;
    };
    let soap = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:DeletePortMapping xmlns:u=\"{service_type}\"><NewRemoteHost></NewRemoteHost><NewExternalPort>{external_port}</NewExternalPort><NewProtocol>UDP</NewProtocol></u:DeletePortMapping></s:Body></s:Envelope>"
    );
    let action = format!("\"{service_type}#DeletePortMapping\"");
    http_request(
        &parsed,
        expected_gateway,
        "POST",
        &[
            ("Content-Type", "text/xml; charset=\"utf-8\""),
            ("SOAPAction", &action),
        ],
        Some(soap.as_bytes()),
    )
    .await
    .is_some()
}

async fn http_request(
    url: &url::Url,
    expected_gateway: Ipv4Addr,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Option<String> {
    let dest = validate_gateway_url(url, expected_gateway)?;
    let mut stream = timeout(UPNP_HTTP_TIMEOUT, TcpStream::connect(SocketAddr::V4(dest)))
        .await
        .ok()?
        .ok()?;
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n",
        dest.ip(),
        dest.port()
    );
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    timeout(UPNP_HTTP_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .ok()?
        .ok()?;
    if let Some(b) = body {
        timeout(UPNP_HTTP_TIMEOUT, stream.write_all(b))
            .await
            .ok()?
            .ok()?;
    }
    let mut resp = Vec::new();
    let _ = timeout(UPNP_HTTP_TIMEOUT, stream.read_to_end(&mut resp)).await;
    let text = String::from_utf8_lossy(&resp);
    let status_line = text.lines().next()?;
    if !status_line.contains(" 200 ") {
        return None;
    }
    let (_, resp_body) = text.split_once("\r\n\r\n")?;
    Some(resp_body.to_string())
}

fn extract_xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(&xml[start..start + end])
}

// ---------------------------------------------------------------------------
// Gateway discovery
// ---------------------------------------------------------------------------

fn resolve_ssdp_addr() -> SocketAddr {
    std::env::var(UPNP_SSDP_ENV)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| UPNP_SSDP_MULTICAST.parse().expect("valid SSDP multicast"))
}

fn resolve_gateway() -> Option<SocketAddr> {
    if let Ok(raw) = std::env::var(GATEWAY_ENV) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") {
            return None;
        }
        if let Ok(addr) = trimmed.parse::<SocketAddr>() {
            return Some(addr);
        }
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return Some(SocketAddr::new(ip, PCP_NATPMP_PORT));
        }
    }
    default_gateway_v4().map(|ip| SocketAddr::new(IpAddr::V4(ip), PCP_NATPMP_PORT))
}

#[cfg(target_os = "linux")]
fn default_gateway_v4() -> Option<Ipv4Addr> {
    let route = std::fs::read_to_string("/proc/net/route").ok()?;
    for line in route.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 3 && cols[1] == "00000000" {
            if let Ok(hex) = u32::from_str_radix(cols[2], 16) {
                let bytes = hex.to_le_bytes();
                let ip = Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]);
                if !ip.is_unspecified() {
                    return Some(ip);
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn default_gateway_v4() -> Option<Ipv4Addr> {
    use crate::runtime::bounded_process::BoundedCommandExt;
    let out = std::process::Command::new("route")
        .args(["-n", "get", "default"])
        .bounded_output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("gateway:") {
            if let Ok(ip) = rest.trim().parse::<Ipv4Addr>() {
                return Some(ip);
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn default_gateway_v4() -> Option<Ipv4Addr> {
    None
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn pcp_and_natpmp_map_renew_and_release_udp_only() {
        eprintln!("case pcp_maps_renews_and_releases_kernel_udp_port_only");
        {
            let router = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let router_addr = router.local_addr().unwrap();
            let seen = Arc::new(Mutex::new(Vec::<(u8, u16, u32)>::new()));
            let seen_srv = Arc::clone(&seen);
            let srv = tokio::spawn(async move {
                let mut buf = [0_u8; 128];
                for _ in 0..3 {
                    let Ok((len, peer)) = router.recv_from(&mut buf).await else {
                        break;
                    };
                    assert!(len >= 60);
                    assert_eq!(buf[0], 2);
                    assert_eq!(buf[1], 1);
                    let proto = buf[36];
                    let int_port = u16::from_be_bytes([buf[40], buf[41]]);
                    let lifetime = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                    seen_srv.lock().unwrap().push((proto, int_port, lifetime));
                    let mut resp = [0_u8; 60];
                    resp[0] = 2;
                    resp[1] = 0x81;
                    resp[3] = 0; // SUCCESS
                    resp[4..8].copy_from_slice(&lifetime.to_be_bytes());
                    resp[24..36].copy_from_slice(&buf[24..36]); // echo nonce
                    resp[36] = proto;
                    resp[40..42].copy_from_slice(&int_port.to_be_bytes());
                    let ext_port = if lifetime == 0 { 0 } else { int_port };
                    resp[42..44].copy_from_slice(&ext_port.to_be_bytes());
                    resp[44..60].copy_from_slice(&ipv4_mapped_v6(Ipv4Addr::new(198, 51, 100, 7)));
                    let _ = router.send_to(&resp, peer).await;
                }
            });

            let local = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 50), 45123);
            let mapped = map_pcp(local, router_addr, 120, None).await.unwrap();
            assert_eq!(mapped.protocol, MappingProtocol::Pcp);
            assert_eq!(mapped.external, "198.51.100.7:45123".parse().unwrap());
            let renewed = renew_mapping(&mapped).await.unwrap();
            assert_eq!(renewed.external, mapped.external);
            assert!(release_mapping(&renewed).await);
            srv.await.unwrap();
            let ops = seen.lock().unwrap();
            assert_eq!(
                ops.as_slice(),
                &[(17, 45123, 120), (17, 45123, 120), (17, 45123, 0)]
            );
        }
        eprintln!("case natpmp_maps_renews_and_releases_udp_only");
        {
            let router = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let router_addr = router.local_addr().unwrap();
            let seen = Arc::new(Mutex::new(Vec::<(u8, u16, u32)>::new()));
            let seen_srv = Arc::clone(&seen);
            let srv = tokio::spawn(async move {
                let mut buf = [0_u8; 64];
                for _ in 0..5 {
                    let Ok((len, peer)) = router.recv_from(&mut buf).await else {
                        break;
                    };
                    if len == 2 && buf[0] == 0 && buf[1] == 0 {
                        let mut resp = [0_u8; 12];
                        resp[1] = 128;
                        resp[8..12].copy_from_slice(&[203, 0, 113, 9]);
                        let _ = router.send_to(&resp, peer).await;
                    } else if len == 12 && buf[0] == 0 && buf[1] == 1 {
                        let int_port = u16::from_be_bytes([buf[4], buf[5]]);
                        let lifetime = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
                        seen_srv.lock().unwrap().push((1, int_port, lifetime));
                        let mut resp = [0_u8; 16];
                        resp[1] = 129;
                        resp[8..10].copy_from_slice(&int_port.to_be_bytes());
                        let ext_port = if lifetime == 0 { 0 } else { int_port };
                        resp[10..12].copy_from_slice(&ext_port.to_be_bytes());
                        resp[12..16].copy_from_slice(&lifetime.to_be_bytes());
                        let _ = router.send_to(&resp, peer).await;
                    }
                }
            });

            let local = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 5), 45124);
            let mapped = map_natpmp(local, router_addr, 90).await.unwrap();
            assert_eq!(mapped.protocol, MappingProtocol::NatPmp);
            assert_eq!(mapped.external, "203.0.113.9:45124".parse().unwrap());
            let renewed = renew_mapping(&mapped).await.unwrap();
            assert_eq!(renewed.external, mapped.external);
            assert!(release_mapping(&renewed).await);
            srv.await.unwrap();
            let ops = seen.lock().unwrap();
            assert_eq!(
                ops.as_slice(),
                &[(1, 45124, 90), (1, 45124, 90), (1, 45124, 0)]
            );
        }
    }

    #[tokio::test]
    async fn upnp_igd_maps_and_deletes_udp_port_only() {
        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let ssdp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp_addr = ssdp.local_addr().unwrap();
        let actions = Arc::new(Mutex::new(Vec::<String>::new()));
        let actions_http = Arc::clone(&actions);

        let ssdp_task = tokio::spawn(async move {
            let mut buf = [0_u8; 1024];
            let (_, peer) = ssdp.recv_from(&mut buf).await.unwrap();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nLOCATION: http://{http_addr}/rootDesc.xml\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n"
            );
            let _ = ssdp.send_to(reply.as_bytes(), peer).await;
        });

        let http_task = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut stream, _) = http_listener.accept().await.unwrap();
                let raw = chariox_kernel_base::test_support::http_fixture::read_http_request_async(
                    &mut stream,
                )
                .await
                .unwrap();
                let req = String::from_utf8_lossy(&raw).to_string();
                let body = if req.starts_with("GET /rootDesc.xml") {
                    "<root><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></root>"
                        .to_string()
                } else if req.contains("GetExternalIPAddress") {
                    actions_http
                        .lock()
                        .unwrap()
                        .push("GetExternalIPAddress".into());
                    "<s:Envelope><NewExternalIPAddress>198.51.100.42</NewExternalIPAddress></s:Envelope>".to_string()
                } else if req.contains("AddPortMapping") {
                    assert!(req.contains("<NewProtocol>UDP</NewProtocol>"));
                    assert!(req.contains("<NewInternalPort>45125</NewInternalPort>"));
                    actions_http.lock().unwrap().push("AddPortMapping".into());
                    "<s:Envelope><u:AddPortMappingResponse/></s:Envelope>".to_string()
                } else if req.contains("DeletePortMapping") {
                    assert!(req.contains("<NewProtocol>UDP</NewProtocol>"));
                    assert!(req.contains("<NewExternalPort>45125</NewExternalPort>"));
                    actions_http
                        .lock()
                        .unwrap()
                        .push("DeletePortMapping".into());
                    "<s:Envelope><u:DeletePortMappingResponse/></s:Envelope>".to_string()
                } else {
                    String::new()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = chariox_kernel_base::test_support::http_fixture::write_http_response_async(
                    &mut stream,
                    resp.as_bytes(),
                )
                .await;
            }
        });

        let local = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 99), 45125);
        let mapped = map_upnp_igd(local, ssdp_addr, Ipv4Addr::LOCALHOST, 300)
            .await
            .unwrap();
        assert_eq!(mapped.protocol, MappingProtocol::UpnpIgd);
        assert_eq!(mapped.external, "198.51.100.42:45125".parse().unwrap());
        assert!(release_mapping(&mapped).await);
        ssdp_task.await.unwrap();
        http_task.await.unwrap();
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            &[
                "GetExternalIPAddress",
                "AddPortMapping",
                "DeletePortMapping"
            ]
        );
    }

    #[tokio::test]
    async fn upnp_igd_rejects_control_url_off_gateway_and_spoofed_ssdp() {
        // 1. Malicious description returning an absolute controlURL pointing off-gateway must be rejected before connecting.
        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let ssdp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp_addr = ssdp.local_addr().unwrap();

        let ssdp_task = tokio::spawn(async move {
            let mut buf = [0_u8; 1024];
            let (_, peer) = ssdp.recv_from(&mut buf).await.unwrap();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nLOCATION: http://{http_addr}/rootDesc.xml\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n"
            );
            let _ = ssdp.send_to(reply.as_bytes(), peer).await;
        });

        let http_task = tokio::spawn(async move {
            let (mut stream, _) = http_listener.accept().await.unwrap();
            let mut req_buf = vec![0_u8; 4096];
            let _ = stream.read(&mut req_buf).await;
            let body = "<root><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>http://169.254.169.254/latest/meta-data</controlURL></service></root>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        });

        let local = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 99), 45126);
        assert!(
            map_upnp_igd(local, ssdp_addr, Ipv4Addr::LOCALHOST, 300)
                .await
                .is_none(),
            "off-gateway controlURL must be rejected"
        );
        ssdp_task.await.unwrap();
        http_task.await.unwrap();

        // 2. SSDP reply from an IP other than the selected gateway must be ignored.
        let ssdp2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp2_addr = ssdp2.local_addr().unwrap();
        let ssdp2_task = tokio::spawn(async move {
            let mut buf = [0_u8; 1024];
            let (_, peer) = ssdp2.recv_from(&mut buf).await.unwrap();
            let reply = "HTTP/1.1 200 OK\r\nLOCATION: http://10.0.0.1:80/rootDesc.xml\r\n\r\n";
            let _ = ssdp2.send_to(reply.as_bytes(), peer).await;
        });
        assert!(
            map_upnp_igd(local, ssdp2_addr, Ipv4Addr::new(10, 0, 0, 1), 300)
                .await
                .is_none(),
            "SSDP reply from non-gateway source must be ignored"
        );
        ssdp2_task.await.unwrap();
    }
}
