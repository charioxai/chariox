//! Policy enforcement, SSRF/private-IP filtering, and TLS configuration for
//! brokered App TCP/TLS connections (`capabilities.tcp`).
use chariox_app_package::TcpAccess;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) struct AppTcpPolicy {
    pub(crate) access: TcpAccess,
    pub(crate) tls_config: Arc<ClientConfig>,
    pub(crate) allow_loopback: bool,
}

impl AppTcpPolicy {
    pub(crate) fn compile(access: TcpAccess) -> Result<Self, String> {
        let tls_config = build_tls_config()?;
        let allow_loopback = std::env::var("CHARIOX_APP_TCP_ALLOW_LOOPBACK")
            .ok()
            .is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes"));
        Ok(Self {
            access,
            tls_config,
            allow_loopback,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_tls(
        access: TcpAccess,
        tls_config: Arc<ClientConfig>,
        allow_loopback: bool,
    ) -> Self {
        Self {
            access,
            tls_config,
            allow_loopback,
        }
    }

    pub(crate) fn check_port(&self, port: u16) -> Result<(), (&'static str, String)> {
        if self.access.allowed_ports.contains(&port) {
            Ok(())
        } else {
            Err((
                "PORT_NOT_ALLOWED",
                format!("TCP port {port} is not declared in capabilities.tcp.allowedPorts"),
            ))
        }
    }

    pub(crate) fn check_tls_mode(&self, use_tls: bool) -> Result<(), (&'static str, String)> {
        if use_tls {
            return Ok(());
        }
        if !self.access.require_tls || self.access.allow_start_tls {
            return Ok(());
        }
        Err((
            "TLS_REQUIRED",
            "capabilities.tcp requires TLS and does not allow plaintext or STARTTLS".into(),
        ))
    }

    pub(crate) fn check_srv_prefix(&self, name: &str) -> Result<(), (&'static str, String)> {
        let lower = name.trim().to_ascii_lowercase();
        if self
            .access
            .dns_srv_prefixes
            .iter()
            .any(|prefix| lower.starts_with(&prefix.to_ascii_lowercase()))
        {
            Ok(())
        } else {
            Err((
                "DNS_SRV_FORBIDDEN",
                format!("DNS SRV name `{name}` does not match capabilities.tcp.dnsSrvPrefixes"),
            ))
        }
    }

    pub(crate) fn check_host_syntax(&self, host: &str) -> Result<String, (&'static str, String)> {
        let trimmed = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if trimmed.is_empty()
            || trimmed.len() > 253
            || trimmed
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
            || trimmed.contains('/')
            || trimmed.contains('@')
        {
            return Err(("INVALID_HOST", "Invalid TCP hostname".into()));
        }
        if !self.access.allow_dynamic_hosts {
            return Err((
                "HOST_NOT_ALLOWED",
                "Dynamic hosts are disabled in capabilities.tcp".into(),
            ));
        }
        Ok(trimmed)
    }

    pub(crate) fn check_ip(&self, ip: IpAddr) -> Result<(), (&'static str, String)> {
        if self.allow_loopback && ip.is_loopback() {
            return Ok(());
        }
        if is_blocked_ip(ip) {
            return Err((
                "HOST_BLOCKED",
                format!("Refused TCP connection to private or reserved IP {ip}"),
            ));
        }
        Ok(())
    }

    pub(crate) async fn resolve_and_validate(
        &self,
        host: &str,
        port: u16,
    ) -> Result<(String, Vec<SocketAddr>), (&'static str, String)> {
        self.check_port(port)?;
        let normalized = self.check_host_syntax(host)?;
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((normalized.as_str(), port))
            .await
            .map_err(|error| {
                (
                    "DNS_ERROR",
                    format!("Failed to resolve `{normalized}`: {error}"),
                )
            })?
            .collect();
        if addrs.is_empty() {
            return Err((
                "DNS_ERROR",
                format!("No addresses resolved for `{normalized}`"),
            ));
        }
        for addr in &addrs {
            self.check_ip(addr.ip())?;
        }
        Ok((normalized, addrs))
    }

    pub(crate) fn server_name(host: &str) -> Result<ServerName<'static>, (&'static str, String)> {
        ServerName::try_from(host.to_owned())
            .map_err(|_| ("INVALID_HOST", format!("Invalid TLS SNI hostname `{host}`")))
    }
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_v4(mapped);
            }
            let seg = v6.segments();
            // Deprecated IPv4-compatible IPv6 (::a.b.c.d)
            if seg[0] == 0
                && seg[1] == 0
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0
            {
                return true;
            }
            // NAT64 well-known prefix 64:ff9b::/96 and local-use 64:ff9b:1::/48
            if seg[0] == 0x0064 && seg[1] == 0xff9b {
                if seg[2] == 0x0001 {
                    return true;
                }
                if seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
                    let embedded = Ipv4Addr::new(
                        (seg[6] >> 8) as u8,
                        (seg[6] & 0xff) as u8,
                        (seg[7] >> 8) as u8,
                        (seg[7] & 0xff) as u8,
                    );
                    return is_blocked_v4(embedded);
                }
            }
            // 6to4 2002::/16 (embeds IPv4 in segments[1..=2])
            if seg[0] == 0x2002 {
                let embedded = Ipv4Addr::new(
                    (seg[1] >> 8) as u8,
                    (seg[1] & 0xff) as u8,
                    (seg[2] >> 8) as u8,
                    (seg[2] & 0xff) as u8,
                );
                return is_blocked_v4(embedded);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (seg[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
        }
    }
}

fn is_blocked_v4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        || (a == 100 && (64..=127).contains(&b)) // RFC 6598 CGNAT 100.64.0.0/10
        || (a == 198 && (18..=19).contains(&b)) // RFC 2544 benchmarking 198.18.0.0/15
        || a >= 240 // RFC 1112 reserved 240.0.0.0/4
        || a == 0
}

pub(crate) fn build_tls_config() -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Ok(extra_pem_path) = std::env::var("CHARIOX_APP_TCP_EXTRA_CA_PEM") {
        let trimmed = extra_pem_path.trim();
        if !trimmed.is_empty() {
            let pem = std::fs::read_to_string(trimmed)
                .map_err(|error| format!("Failed to read CHARIOX_APP_TCP_EXTRA_CA_PEM: {error}"))?;
            for cert in parse_pem_certificates(&pem)? {
                roots
                    .add(cert)
                    .map_err(|error| format!("Failed to add extra CA cert: {error}"))?;
            }
        }
    }
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn parse_pem_certificates(
    pem: &str,
) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>, String> {
    use base64::Engine;
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut certs = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let after_begin = &rest[start + BEGIN.len()..];
        let Some(end) = after_begin.find(END) else {
            return Err("Unterminated PEM certificate block".into());
        };
        let b64: String = after_begin[..end]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|error| format!("Invalid PEM base64 certificate: {error}"))?;
        certs.push(rustls::pki_types::CertificateDer::from(der));
        rest = &after_begin[end + END.len()..];
    }
    Ok(certs)
}

#[allow(dead_code)]
fn _assert_v6_type(_: Ipv6Addr) {}
