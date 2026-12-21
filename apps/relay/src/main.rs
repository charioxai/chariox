// SPDX-License-Identifier: AGPL-3.0-only

use chariox_relay::auth::{AccountIssuer, KernelIssuerKeys, KERNEL_ISSUER_KEYS_ENV};
use chariox_relay::{RelayAuthVerifier, RelayConfig, RelayServer};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match (args.first().and_then(|arg| arg.to_str()), args.len()) {
        (None, 0) => {}
        (Some("--help" | "-h"), 1) => {
            println!("usage: chariox-relay [--help | --version]\n\nWith no arguments, run the relay. Configure it through CHARIOX_RELAY_HOST,\nCHARIOX_RELAY_PORT and the relay authentication environment settings.\n  -h, --help  Print usage and exit\n  --version   Print the package version and exit");
            return Ok(());
        }
        (Some("--version"), 1) => {
            println!("chariox-relay {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        _ => {
            eprintln!(
                "error: unknown or additional relay argument\nRun chariox-relay --help for usage."
            );
            std::process::exit(2);
        }
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main())
}

async fn async_main() -> Result<(), Box<dyn std::error::Error>> {
    let config = RelayConfig::load_from_env()?;
    let scoped_verifier = scoped_verifier_from_env()?;
    let kernel_issuer_verifier = kernel_issuer_verifier_from_settings(
        std::env::var(KERNEL_ISSUER_KEYS_ENV).ok(),
        config.shared_token.clone(),
        scoped_verifier.is_some(),
    )?;
    let kernel_issuers = kernel_issuer_verifier.is_some();
    let scoped_verifier = kernel_issuer_verifier.or(scoped_verifier);
    if let Some(message) = open_access_startup_error(
        &config.host,
        config.shared_token.is_some(),
        scoped_verifier.is_some(),
        parse_env_flag(
            std::env::var("CHARIOX_RELAY_ALLOW_OPEN_ACCESS")
                .ok()
                .as_deref(),
        ),
    ) {
        eprintln!(
            "{}",
            json!({
                "component": "chariox-relay",
                "level": "error",
                "event": "relay_open_access_refused",
                "fields": { "host": config.host, "message": message },
            })
        );
        return Err(message.into());
    }
    let server = if let Some(verifier) = scoped_verifier {
        RelayServer::with_auth_verifier(config.clone(), verifier)
    } else {
        RelayServer::new(config.clone())
    };
    let draining = parse_relay_draining(std::env::var("CHARIOX_RELAY_DRAINING").ok().as_deref());
    server.set_draining(draining);
    eprintln!(
        "{}",
        json!({
            "component": "chariox-relay",
            "level": "info",
            "event": "relay_process_starting",
            "fields": {
                "host": config.host,
                "port": config.port,
                "package_version": env!("CARGO_PKG_VERSION"),
                "build_commit": std::env::var("CHARIOX_BUILD_COMMIT").ok(),
                "draining": draining,
                "scoped_verifier": std::env::var("CHARIOX_RELAY_SCOPED_ISSUER")
                    .ok()
                    .map(|value| !value.trim().is_empty())
                    .unwrap_or(false),
                "kernel_issuers": kernel_issuers,
            },
        })
    );
    // Optional: pull account/identity revocations from the hosted control
    // plane into this relay's registry so revoked tokens are rejected.
    let _revocation_shutdown_tx =
        if let Some((cloud_url, realm, secret)) = revocation_sync_from_env()? {
            let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            eprintln!(
                "{}",
                json!({
                    "component": "chariox-relay",
                    "level": "info",
                    "event": "revocation_sync_enabled",
                    "fields": { "realm_id": realm },
                })
            );
            tokio::spawn(chariox_relay::revocation_sync::run_revocation_sync(
                cloud_url,
                realm,
                secret,
                server.revocations(),
                revocation_sync_interval_from_env(),
                shutdown_rx,
            ));
            Some(shutdown_tx)
        } else {
            None
        };
    // Optional: report the byte counters per realm and stream scope to the
    // hosted control plane. Stopping the relay sends one last report.
    let usage_report = if let Some(config) = usage_report_from_env()? {
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        eprintln!(
            "{}",
            json!({
                "component": "chariox-relay",
                "level": "info",
                "event": "usage_report_enabled",
                "fields": { "relay_id": config.relay_id },
            })
        );
        let task = tokio::spawn(chariox_relay::usage_report::run_usage_report(
            config.cloud_url,
            config.relay_id,
            config.secret,
            config.spool,
            server.usage_meter(),
            config.interval,
            shutdown_rx,
        ));
        Some((shutdown_tx, task))
    } else {
        None
    };
    if let Some(address) = stun_address_from_env()? {
        serve_stun(address, server.turn_service()).await?;
    }
    let served = server.run().await;
    if let Some((shutdown_tx, task)) = usage_report {
        let _ = shutdown_tx.send(true);
        let _ = task.await;
    }
    served?;
    Ok(())
}

/// MP-08: UDP 3478 on every interface unless `CHARIOX_RELAY_STUN_ADDRESS`
/// names another address or `off`.
fn stun_address_from_env() -> Result<Option<std::net::SocketAddr>, String> {
    parse_stun_address(std::env::var("CHARIOX_RELAY_STUN_ADDRESS").ok().as_deref())
}

fn parse_stun_address(value: Option<&str>) -> Result<Option<std::net::SocketAddr>, String> {
    match value.map(str::trim) {
        None | Some("") => Ok(Some(std::net::SocketAddr::from((
            [0, 0, 0, 0],
            chariox_relay::stun::DEFAULT_PORT,
        )))),
        Some("off") => Ok(None),
        Some(address) => address.parse().map(Some).map_err(|_| {
            format!("CHARIOX_RELAY_STUN_ADDRESS must be ip:port or off, got `{address}`")
        }),
    }
}

fn parse_turn_port_range(value: Option<&str>) -> Result<(u16, u16), String> {
    match value.map(str::trim) {
        None | Some("") => Ok((
            chariox_relay::turn::DEFAULT_PORT_RANGE_START,
            chariox_relay::turn::DEFAULT_PORT_RANGE_END,
        )),
        Some(raw) => {
            let (a, b) = raw.split_once('-').ok_or_else(|| {
                format!("CHARIOX_RELAY_TURN_PORT_RANGE must be start-end, got `{raw}`")
            })?;
            let start: u16 = a
                .trim()
                .parse()
                .map_err(|_| format!("invalid TURN port range start `{a}`"))?;
            let end: u16 = b
                .trim()
                .parse()
                .map_err(|_| format!("invalid TURN port range end `{b}`"))?;
            if start == 0 || start > end {
                return Err(format!("invalid TURN port range `{raw}`"));
            }
            Ok((start, end))
        }
    }
}

/// Starts the multiplexed STUN Binding + RFC 8656 TURN UDP responder on port 3478.
async fn serve_stun(
    address: std::net::SocketAddr,
    turn: std::sync::Arc<chariox_relay::turn::TurnService>,
) -> Result<(), String> {
    let socket = match tokio::net::UdpSocket::bind(address).await {
        Ok(socket) => socket,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            eprintln!(
                "{}",
                json!({
                    "component": "chariox-relay",
                    "level": "warn",
                    "event": "relay_stun_port_in_use",
                    "fields": { "address": address.to_string() },
                })
            );
            return Ok(());
        }
        Err(error) => {
            return Err(format!(
                "STUN/TURN responder cannot bind {address}: {error}; set CHARIOX_RELAY_STUN_ADDRESS to another ip:port or off"
            ))
        }
    };
    let port_range = parse_turn_port_range(
        std::env::var("CHARIOX_RELAY_TURN_PORT_RANGE")
            .ok()
            .as_deref(),
    )?;
    let external_ip = std::env::var("CHARIOX_RELAY_TURN_EXTERNAL_IP")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(|v| {
            v.parse::<std::net::IpAddr>()
                .map_err(|_| format!("CHARIOX_RELAY_TURN_EXTERNAL_IP is not an IP: `{v}`"))
        })
        .transpose()?;
    let public_host = std::env::var("CHARIOX_RELAY_TURN_PUBLIC_HOST")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let local_addr = socket.local_addr().unwrap_or(address);
    turn.update_network(local_addr, external_ip, port_range);
    if public_host.is_some() {
        turn.set_public_host(public_host);
    }
    eprintln!(
        "{}",
        json!({
            "component": "chariox-relay",
            "level": "info",
            "event": "relay_stun_listening",
            "fields": {
                "address": local_addr.to_string(),
                "turn_enabled": true,
                "turn_port_range": format!("{}-{}", port_range.0, port_range.1),
            },
        })
    );
    tokio::spawn(chariox_relay::turn::serve(socket, turn));
    Ok(())
}

struct UsageReportEnv {
    cloud_url: String,
    relay_id: String,
    secret: String,
    spool: std::path::PathBuf,
    interval: std::time::Duration,
}

fn usage_report_from_env() -> Result<Option<UsageReportEnv>, String> {
    let read = |name| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let Some(cloud_url) = read("CHARIOX_RELAY_USAGE_URL") else {
        return Ok(None);
    };
    let relay_id = read("CHARIOX_RELAY_ID").ok_or("usage reporting requires CHARIOX_RELAY_ID")?;
    let spool = read("CHARIOX_RELAY_USAGE_SPOOL")
        .ok_or("usage reporting requires CHARIOX_RELAY_USAGE_SPOOL (a directory on disk)")?;
    let secret = read("CHARIOX_RELAY_SCOPED_HMAC_SECRET")
        .ok_or("authenticated usage reporting requires CHARIOX_RELAY_SCOPED_HMAC_SECRET")?;
    let interval = read("CHARIOX_RELAY_USAGE_INTERVAL_SECS")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(chariox_relay::usage_report::DEFAULT_USAGE_REPORT_INTERVAL);
    Ok(Some(UsageReportEnv {
        cloud_url,
        relay_id,
        secret,
        spool: spool.into(),
        interval,
    }))
}

fn revocation_sync_from_env() -> Result<Option<(String, String, String)>, String> {
    let read = |name| {
        std::env::var(name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let cloud_url = read("CHARIOX_RELAY_REVOCATION_URL");
    let realm = read("CHARIOX_RELAY_REVOCATION_REALM");
    if cloud_url.is_none() && realm.is_none() {
        return Ok(None);
    }
    let cloud_url = cloud_url.ok_or("revocation sync requires CHARIOX_RELAY_REVOCATION_URL")?;
    let realm = realm.ok_or("revocation sync requires CHARIOX_RELAY_REVOCATION_REALM")?;
    let secret = read("CHARIOX_RELAY_SCOPED_HMAC_SECRET")
        .ok_or("authenticated Cloud revocation sync requires CHARIOX_RELAY_SCOPED_HMAC_SECRET")?;
    Ok(Some((cloud_url, realm, secret)))
}

fn revocation_sync_interval_from_env() -> std::time::Duration {
    std::env::var("CHARIOX_RELAY_REVOCATION_INTERVAL_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(std::time::Duration::from_secs)
        .unwrap_or(chariox_relay::revocation_sync::DEFAULT_REVOCATION_SYNC_INTERVAL)
}

fn parse_relay_draining(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on" | "draining")
    )
}

fn parse_env_flag(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

// A relay bound beyond loopback with no verifier at all would accept every
// request; that must be an explicit operator decision, never a silent default.
fn open_access_startup_error(
    host: &str,
    has_shared_token: bool,
    has_scoped_verifier: bool,
    allow_open_access: bool,
) -> Option<String> {
    if has_shared_token || has_scoped_verifier || allow_open_access {
        return None;
    }
    if host_is_loopback(host) {
        return None;
    }
    Some(format!(
        "refusing to start an unauthenticated relay on non-loopback host `{host}`; \
         set CHARIOX_RELAY_TOKEN, configure a scoped issuer, or explicitly opt in \
         with CHARIOX_RELAY_ALLOW_OPEN_ACCESS=1"
    ))
}

fn host_is_loopback(host: &str) -> bool {
    let host = host.trim();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

// A self-hosted relay trusts its home kernel's issuer by public key alone.
// The operator token stays the kernel's own registration credential.
fn kernel_issuer_verifier_from_settings(
    keys: Option<String>,
    operator_token: Option<String>,
    cloud_issuer: bool,
) -> Result<Option<RelayAuthVerifier>, String> {
    let Some(keys) = keys.filter(|keys| !keys.trim().is_empty()) else {
        return Ok(None);
    };
    if cloud_issuer {
        return Err(format!(
            "{KERNEL_ISSUER_KEYS_ENV} is for self-hosted relays; remove it or the Cloud scoped issuer settings"
        ));
    }
    let operator_token = operator_token.ok_or_else(|| {
        format!("{KERNEL_ISSUER_KEYS_ENV} requires CHARIOX_RELAY_TOKEN for the kernel's own registration")
    })?;
    Ok(Some(RelayAuthVerifier::self_hosted(
        operator_token,
        KernelIssuerKeys::parse(&keys)?,
    )))
}

fn scoped_verifier_from_env() -> Result<Option<RelayAuthVerifier>, String> {
    scoped_verifier_from_settings(|name| std::env::var(name).ok())
}

fn scoped_verifier_from_settings(
    read: impl Fn(&str) -> Option<String>,
) -> Result<Option<RelayAuthVerifier>, String> {
    let issuer = read("CHARIOX_RELAY_SCOPED_ISSUER");
    let keys = read("CHARIOX_RELAY_ISSUER_PUBLIC_KEYS");
    let audience = read("CHARIOX_RELAY_PUBLIC_URL");
    let realms = read("CHARIOX_RELAY_ALLOWED_REALMS");
    if issuer.is_none()
        && keys.is_none()
        && audience.is_none()
        && realms.is_none()
        && read("CHARIOX_RELAY_SCOPED_HMAC_SECRET").is_none()
    {
        return Ok(None);
    }
    let trust = AccountIssuer::parse(
        &issuer.ok_or("Set CHARIOX_RELAY_SCOPED_ISSUER")?,
        &keys.ok_or("Set CHARIOX_RELAY_ISSUER_PUBLIC_KEYS to the issuer's public keys")?,
        &audience.ok_or("Set CHARIOX_RELAY_PUBLIC_URL to the relay's public wss URL")?,
        &realms.ok_or("Set CHARIOX_RELAY_ALLOWED_REALMS to the allowed account realms")?,
    )?;
    Ok(Some(RelayAuthVerifier::account(trust, None)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mp08_stun_address_defaults_to_3478_and_can_be_moved_or_turned_off() {
        assert_eq!(
            parse_stun_address(None).unwrap(),
            Some("0.0.0.0:3478".parse().unwrap())
        );
        assert_eq!(
            parse_stun_address(Some(" [::]:3479 ")).unwrap(),
            Some("[::]:3479".parse().unwrap())
        );
        assert_eq!(parse_stun_address(Some("off")).unwrap(), None);
        assert!(parse_stun_address(Some("3478")).is_err());
    }

    #[test]
    fn parse_relay_draining_accepts_only_explicit_truthy_values() {
        for value in ["1", "true", "TRUE", " yes ", "on", "draining"] {
            assert!(
                parse_relay_draining(Some(value)),
                "{value} should enable draining"
            );
        }
        for value in [None, Some(""), Some("0"), Some("false"), Some("healthy")] {
            assert!(!parse_relay_draining(value));
        }
    }

    #[test]
    fn open_access_requires_explicit_opt_in_on_non_loopback_hosts() {
        assert!(open_access_startup_error("0.0.0.0", false, false, false).is_some());
        assert!(open_access_startup_error("192.168.1.10", false, false, false).is_some());
        assert!(open_access_startup_error("relay.example.com", false, false, false).is_some());
        assert!(open_access_startup_error("0.0.0.0", false, false, true).is_none());
    }

    #[test]
    fn configured_auth_or_loopback_hosts_start_without_opt_in() {
        assert!(open_access_startup_error("0.0.0.0", true, false, false).is_none());
        assert!(open_access_startup_error("0.0.0.0", false, true, false).is_none());
        assert!(open_access_startup_error("127.0.0.1", false, false, false).is_none());
        assert!(open_access_startup_error("::1", false, false, false).is_none());
        assert!(open_access_startup_error("localhost", false, false, false).is_none());
    }
    #[test]
    fn partial_or_blank_scoped_configuration_fails_closed() {
        assert!(scoped_verifier_from_settings(|_| None).unwrap().is_none());
        let key = chariox_relay::auth::encode_kernel_issuer_public_key(
            &ed25519_dalek::SigningKey::from_bytes(&[1; 32]).verifying_key(),
        );
        let config = [
            ("CHARIOX_RELAY_SCOPED_ISSUER", "issuer"),
            ("CHARIOX_RELAY_ISSUER_PUBLIC_KEYS", key.as_str()),
            ("CHARIOX_RELAY_PUBLIC_URL", "wss://relay.example.test/ws"),
            ("CHARIOX_RELAY_ALLOWED_REALMS", "account"),
        ];
        let read = |name: &str| {
            config
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        };
        assert!(scoped_verifier_from_settings(read).unwrap().is_some());
        for (required, _) in config {
            assert!(scoped_verifier_from_settings(|k| read(k).filter(|_| k != required)).is_err());
            assert!(scoped_verifier_from_settings(|k| if k == required {
                Some(" ".into())
            } else {
                read(k)
            })
            .is_err());
        }
    }

    #[test]
    fn kernel_issuer_keys_need_the_operator_token_and_exclude_cloud_issuers() {
        let key = chariox_relay::auth::encode_kernel_issuer_public_key(
            &ed25519_dalek::SigningKey::from_bytes(&[1; 32]).verifying_key(),
        );
        let line = format!("chariox-kernel:home={key}");
        assert!(kernel_issuer_verifier_from_settings(None, None, false)
            .unwrap()
            .is_none());
        assert!(kernel_issuer_verifier_from_settings(Some(line.clone()), None, false).is_err());
        assert!(
            kernel_issuer_verifier_from_settings(Some(line.clone()), Some("op".into()), true)
                .is_err()
        );
        assert!(matches!(
            kernel_issuer_verifier_from_settings(Some(line), Some("op".into()), false),
            Ok(Some(RelayAuthVerifier::SelfHosted(_)))
        ));
    }
}
