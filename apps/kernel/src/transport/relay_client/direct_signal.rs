// SPDX-License-Identifier: AGPL-3.0-only

//! Opt-in one-shot TCP signalling. Runtime frames use the existing WebRTC
//! transport. Addresses are routing hints only and never establish trust.
mod envelope;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, RwLock, Semaphore};
use tokio::time::timeout;

use super::rtc_dial::IcePhase;
use super::RelayClientState;
use crate::config::DaemonConfig;
use crate::runtime::router::CommandRouter;
use crate::runtime::terminal_pairings::public_key_thumbprint;
use crate::session::unix_epoch_ms;
use crate::transport::relay_peer::RelayPeerResponse;
use envelope::{Offer, RecentOffers, MAX_BYTES};

const MAX_PENDING: usize = 8;
const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Pairing {
    pub(super) machine: String,
    paired_at: u64,
    thumbprint: String,
}

impl Pairing {
    pub(super) fn current(id: &str, key: &str) -> Option<Self> {
        // A daemon pin binds the name. A separate owner-approved machine
        // pairing authorizes the key. Neither a sighting nor a pin suffices.
        if DaemonConfig::relay_peer_public_key_entries()
            .get(id)?
            .as_str()
            != key
        {
            return None;
        }
        let thumbprint = public_key_thumbprint(key);
        let entry = DaemonConfig::machine_registry_entries()
            .into_iter()
            .find(|entry| {
                entry.approved
                    && entry.directory.is_none()
                    && entry.public_key_thumbprint.as_ref() == Some(&thumbprint)
            })?;
        Some(Self {
            machine: entry.machine_id,
            paired_at: entry.paired_at_ms?,
            thumbprint,
        })
    }
}

pub(super) fn address(peer: &str) -> Option<SocketAddr> {
    if peer.starts_with("slice:") {
        return None;
    }
    let hints = std::env::var("CHARIOX_DIRECT_PEERS").ok()?;
    hints
        .split(',')
        .filter_map(|s| s.trim().split_once('='))
        .find(|(id, _)| *id == peer)?
        .1
        .parse()
        .ok()
}

async fn read(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let len = usize::from(stream.read_u16().await.ok()?);
    if !(1..=MAX_BYTES).contains(&len) {
        return None;
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await.ok()?;
    Some(bytes)
}

async fn write(stream: &mut TcpStream, bytes: &[u8]) -> Option<()> {
    stream.write_u16(bytes.len().try_into().ok()?).await.ok()?;
    stream.write_all(bytes).await.ok()
}

pub(super) async fn exchange(
    addr: SocketAddr,
    config: &DaemonConfig,
    id: &str,
    key: &str,
    sdp: &str,
    ice: IcePhase,
) -> Option<RelayPeerResponse> {
    timeout(DEADLINE, async {
        let offer = Offer::new(config, id, sdp, ice, unix_epoch_ms());
        let bytes = offer.seal(config, key)?;
        let mut stream = TcpStream::connect(addr).await.ok()?;
        write(&mut stream, &bytes).await?;
        let answer = read(&mut stream).await?;
        offer.verify_answer(config, key, &answer, unix_epoch_ms())
    })
    .await
    .ok()?
}

async fn respond(
    mut stream: TcpStream,
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    recent: Arc<RecentOffers>,
) -> Option<()> {
    let bytes = read(&mut stream).await?;
    let config = router.relay_config_snapshot();
    let (offer, key) = Offer::open(&config, &bytes, unix_epoch_ms())?;
    let pairing = Pairing::current(&offer.sender_id, &key)?;
    let guard = state.read().await;
    if guard.pinned_peer_public_key(&offer.sender_id).as_deref() != Some(&key)
        || !recent.reserve(&offer, unix_epoch_ms())
    {
        return None;
    }
    let direct = Arc::clone(&guard.peer_direct);
    drop(guard);
    let response = direct
        .accept_peer_direct_connect(
            router,
            state,
            &offer.sender_id,
            &key,
            super::peer_direct::Admission::Paired(pairing, offer.ice),
            &offer.sdp,
        )
        .await
        .ok()?;
    write(&mut stream, &offer.answer(&config, &key, response)?).await
}

#[derive(Default)]
struct Attempts(HashMap<IpAddr, (Instant, usize)>);

impl Attempts {
    fn admit(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.0
            .retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(1));
        if self.0.len() >= 256 && !self.0.contains_key(&ip) {
            return false;
        }
        let (_, count) = self.0.entry(ip).or_insert((now, 0));
        if *count >= MAX_PENDING {
            return false;
        }
        *count += 1;
        true
    }
}

pub(super) async fn serve(
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    shutdown: watch::Receiver<bool>,
) {
    let Ok(bind) = std::env::var("CHARIOX_DIRECT_LISTEN") else {
        return;
    };
    let listener = match bind.parse::<SocketAddr>() {
        Ok(addr) if addr.port() != 0 => TcpListener::bind(addr).await.ok(),
        _ => None,
    };
    let Some(listener) = listener else {
        crate::logging::warn_with_fields(
            "daemon.direct",
            "cannot bind CHARIOX_DIRECT_LISTEN; check the IP address and port",
            serde_json::json!({}),
        );
        return;
    };
    listen(listener, router, state, shutdown).await;
}

pub(super) async fn listen(
    listener: TcpListener,
    router: Arc<CommandRouter>,
    state: Arc<RwLock<RelayClientState>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let permits = Arc::new(Semaphore::new(MAX_PENDING));
    let recent = Arc::new(RecentOffers::default());
    let mut attempts = Attempts::default();
    let mut tasks = tokio::task::JoinSet::new();
    while !*shutdown.borrow() {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
            accepted = listener.accept() => {
                let Ok((stream, addr)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                if !attempts.admit(addr.ip(), Instant::now()) { continue; }
                let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else { continue };
                let response = respond(stream, Arc::clone(&router), Arc::clone(&state), Arc::clone(&recent));
                tasks.spawn(async move {
                    let _permit = permit;
                    let _ = timeout(DEADLINE, response).await;
                });
            }
        }
    }
}

/// A registration also includes relay authentication. Only the public worker
/// fields used by selection may travel in the encrypted channel proof.
pub(super) fn worker_presence(
    router: &CommandRouter,
) -> chariox_relay::protocol::RelayKernelPresence {
    let registration = router.relay_registration();
    chariox_relay::protocol::RelayKernelPresence {
        kernel_id: registration.daemon_id,
        machine_id: registration.machine_id,
        machine_alias: registration.machine_alias,
        relay_alias: None,
        kernel_alias: registration.kernel_alias,
        available_providers: registration.available_providers,
        provider_accounts: Vec::new(),
        capabilities: registration.capabilities,
        accepting_remote_leases: registration.accepting_remote_leases,
        leased_agent_count: registration.leased_agent_count,
        local_session_count: registration.local_session_count,
        public_key: registration.public_key,
        local_protocol: registration.local_protocol,
        kernel_started_at_ms: Some(registration.kernel_started_at_ms),
    }
}

/// Discovery may continue on the configured relay, but retrying an absent
/// relay after a failed private route only hides the actionable error.
pub(crate) async fn discover_paired_worker(
    config: &DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    id: &str,
) -> Result<Option<chariox_relay::protocol::RelayKernelPresence>, crate::DaemonError> {
    let worker = paired_worker(config, state, id).await;
    if worker.is_none() && config.relay_url.is_none() && address(id).is_some() {
        return Err(crate::DaemonError::LocalTransport {
            operation: "connect paired machine",
            message: "Direct connection unavailable. Check the pairing and address, try the same network or a private network, or configure a relay.".into(),
        });
    }
    Ok(worker)
}

/// A direct address never resolves a relay alias or a managed slice.
pub(crate) async fn paired_worker(
    config: &DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    id: &str,
) -> Option<chariox_relay::protocol::RelayKernelPresence> {
    address(id)?;
    let (manager, key) = {
        let guard = state.read().await;
        (
            Arc::clone(&guard.peer_direct),
            guard.pinned_peer_public_key(id)?,
        )
    };
    let grant = Pairing::current(id, &key)?;
    manager.start_paired_link(config, state, id, &key).await;
    let worker = manager.paired_worker(id)?;
    (worker.machine_id == grant.machine && worker.public_key == key && worker.kernel_id == id)
        .then_some(worker)
}
