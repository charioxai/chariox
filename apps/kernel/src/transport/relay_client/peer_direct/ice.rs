// SPDX-License-Identifier: AGPL-3.0-only

//! Try fresh offers in order. Only a transport failure after a verified
//! answer can advance discovery. Application frames never enter this loop.
use super::*;
use crate::session::unix_epoch_ms;
use chariox_relay::protocol::RelayIceServer;

pub(super) const NAT_BUDGET: Duration = Duration::from_millis(1_800);

pub(super) fn host_budget(addr: SocketAddr) -> Duration {
    let local = match addr.ip() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback() || ip.is_unicast_link_local(),
    };
    Duration::from_millis(if local { 400 } else { 800 })
}

fn configured_stun() -> Option<SocketAddr> {
    let value = std::env::var("CHARIOX_DIRECT_STUN").ok()?;
    let parsed = value.parse::<SocketAddr>().ok().filter(|addr| {
        addr.port() != 0 && !addr.ip().is_unspecified() && !addr.ip().is_multicast()
    });
    if parsed.is_none() {
        crate::logging::warn_with_fields(
            "daemon.peer_direct",
            "expected an IP address and nonzero UDP port for CHARIOX_DIRECT_STUN",
            serde_json::json!({}),
        );
    }
    parsed
}

fn usable_turn(server: &RelayIceServer, url: Option<&str>, now: u64) -> bool {
    server.expires_at_ms.is_none_or(|expires| expires > now)
        && server.username.as_ref().is_some_and(|s| !s.is_empty())
        && server.credential.as_ref().is_some_and(|s| !s.is_empty())
        && server
            .urls
            .iter()
            .any(|u| super::super::turn_client::parse_turn_udp_url(u, url).is_some())
}

pub(super) async fn options(
    config: &DaemonConfig,
    state: &RwLock<RelayClientState>,
    phase: IcePhase,
) -> RtcDialOptions {
    let mut options = RtcDialOptions::default();
    if phase == IcePhase::Host {
        return options;
    }
    options.stun_servers = match configured_stun() {
        Some(addr) => vec![addr],
        None => resolve_relay_stun(config).await,
    };
    if phase == IcePhase::Turn {
        let guard = state.read().await;
        options.relay_url = guard.connected_relay_url.clone();
        let now = unix_epoch_ms();
        options.ice_servers = guard
            .ice_servers
            .iter()
            .filter(|s| usable_turn(s, options.relay_url.as_deref(), now))
            .cloned()
            .collect();
    }
    options
}

fn attempts(addr: SocketAddr, stun: bool, turn: bool) -> Vec<(IcePhase, Duration)> {
    if !stun && !turn {
        return vec![(IcePhase::Host, OPEN_TIMEOUT)];
    }
    let mut phases = vec![(IcePhase::Host, host_budget(addr))];
    if stun {
        phases.push((
            IcePhase::Stun,
            if turn { NAT_BUDGET / 2 } else { NAT_BUDGET },
        ));
    }
    if turn {
        phases.push((
            IcePhase::Turn,
            if stun { NAT_BUDGET / 2 } else { NAT_BUDGET },
        ));
    }
    phases
}

pub(super) struct Connected {
    pub handle: rtc_dial::RtcDialHandle,
    pub grant: String,
    pub endpoint_epoch: String,
    pub signalling_ms: f64,
}

pub(super) async fn connect(
    manager: &PeerDirectManager,
    config: &DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    id: &str,
    key: &str,
    paired: Option<&(SocketAddr, Pairing)>,
) -> Result<Connected, String> {
    let phases = if let Some((addr, _)) = paired {
        let guard = state.read().await;
        let url = guard.connected_relay_url.as_deref();
        let now = unix_epoch_ms();
        let turn = guard.ice_servers.iter().any(|s| usable_turn(s, url, now));
        attempts(
            *addr,
            configured_stun().is_some() || config.relay_url.is_some(),
            turn,
        )
    } else {
        // Existing relay admission negotiates all its candidates together.
        vec![(IcePhase::Turn, OPEN_TIMEOUT)]
    };
    let mut phases = phases.into_iter().peekable();
    while let Some((phase, budget)) = phases.next() {
        if let Some((_, grant)) = paired {
            if Pairing::current(id, key).as_ref() != Some(grant) {
                return Err("machine pairing changed".into());
            }
        }
        let started = Instant::now();
        let mut settings = options(config, state, phase).await;
        settings.connect_timeout = budget;
        let mut pending = rtc_dial::create_offer(settings).await?;
        let sent = Instant::now();
        let response = if let Some((addr, _)) = paired {
            direct_signal::exchange(*addr, config, id, key, pending.offer_sdp(), phase)
                .await
                .ok_or_else(|| "direct signalling failed".to_string())
        } else {
            super::super::peer_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
                config,
                state,
                ClientTarget {
                    daemon_id: Some(id.to_owned()),
                    daemon_alias: None,
                },
                key,
                RelayPeerRequest::PeerDirectConnect {
                    offer: pending.offer_sdp().to_owned(),
                },
                Duration::from_secs(8),
            )
            .await
            .map_err(|e| e.to_string())
        };
        let signalling_ms = sent.elapsed().as_secs_f64() * 1000.0;
        let (answer, grant, endpoint_epoch) = match response {
            Ok(RelayPeerResponse::PeerDirectConnectIssued {
                answer,
                grant,
                kernel_id,
                endpoint_epoch,
                ..
            }) if kernel_id == id => (answer, grant, endpoint_epoch),
            other => {
                pending.close_gracefully().await;
                return Err(other
                    .err()
                    .unwrap_or_else(|| "invalid peer direct grant".into()));
            }
        };
        if phases.peek().is_some() {
            if let Some(dial) = manager
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .dialing
                .get_mut(id)
            {
                dial.traversal = true;
            }
        }
        if paired.is_some() {
            pending.limit_connect_time(budget.saturating_sub(started.elapsed()));
        }
        match pending.connect(&answer).await {
            Ok(handle) => {
                return Ok(Connected {
                    handle,
                    grant,
                    endpoint_epoch,
                    signalling_ms,
                })
            }
            Err(reason) if phases.peek().is_none() => return Err(reason),
            Err(_) => continue,
        }
    }
    Err("no direct ICE candidates".into())
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_signal_orders_discovery_and_bounds_the_relay_head_start() {
        let local = "192.168.10.2:38000".parse().unwrap();
        let public = "[2001:db8::1]:38000".parse().unwrap();
        let ms = Duration::from_millis;
        assert_eq!(
            attempts(local, true, true),
            [
                (IcePhase::Host, ms(400)),
                (IcePhase::Stun, ms(900)),
                (IcePhase::Turn, ms(900)),
            ]
        );
        assert_eq!(
            attempts(public, true, false),
            [(IcePhase::Host, ms(800)), (IcePhase::Stun, NAT_BUDGET),]
        );
        assert_eq!(
            attempts(local, false, false),
            [(IcePhase::Host, OPEN_TIMEOUT)]
        );
    }

    #[tokio::test]
    async fn direct_signal_can_learn_a_mapping_from_a_local_stun_service() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let client = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let base = client.local_addr().unwrap();
        let mapped: SocketAddr = "192.0.2.1:44000".parse().unwrap();
        let respond = async {
            let mut bytes = [0; 512];
            let (len, from) = server.recv_from(&mut bytes).await.unwrap();
            assert_eq!(from, base);
            let answer = stun::binding_response(&bytes[..len], mapped).unwrap();
            server.send_to(&answer, from).await.unwrap();
        };
        let (seen, ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(stun_lookup_quick(client, base, addr), respond)
        })
        .await
        .unwrap();
        assert_eq!(seen, Some((mapped, base)));
    }

    #[tokio::test]
    async fn direct_signal_keeps_turn_out_of_host_and_stun_attempts() {
        let config = DaemonConfig::for_tests();
        let state = RwLock::new(RelayClientState::with_pinned_peer_public_keys(
            Default::default(),
        ));
        let mut server = RelayIceServer {
            urls: vec!["turn:127.0.0.1:3478".into()],
            username: Some("example".into()),
            credential: Some("fixture".into()),
            expires_at_ms: Some(unix_epoch_ms() + 60_000),
        };
        state.write().await.ice_servers.push(server.clone());
        let host = options(&config, &state, IcePhase::Host).await;
        assert!(host.stun_servers.is_empty() && host.ice_servers.is_empty());
        assert!(options(&config, &state, IcePhase::Stun)
            .await
            .ice_servers
            .is_empty());
        assert_eq!(
            options(&config, &state, IcePhase::Turn)
                .await
                .ice_servers
                .len(),
            1
        );
        server.expires_at_ms = Some(unix_epoch_ms());
        state.write().await.ice_servers = vec![server];
        assert!(options(&config, &state, IcePhase::Turn)
            .await
            .ice_servers
            .is_empty());
    }
}
