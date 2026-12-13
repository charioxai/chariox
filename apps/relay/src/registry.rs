use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::net::SocketAddr;
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::auth::{RelayAction, DEFAULT_RELAY_REALM_ID};
use crate::protocol::{
    DaemonRegistration, RelayCallerIdentity, RelayConnectionRole, RelayDisplayTunnelHeader,
    RelayError, RelayKernelPresence, RelayMachinePresence, RelayProviderAccountSummary,
    RelayUpdateNeededKernel,
};

use crate::outgoing::QueueStats;
pub(crate) use crate::outgoing::RelaySender;
pub(crate) type DisplayStreamSender = mpsc::Sender<DisplayStreamEvent>;

#[derive(Debug, Clone)]
pub(crate) struct PeerHandle {
    pub(crate) sender: RelaySender,
    pub(crate) role: RelayConnectionRole,
    pub(crate) realm_id: Option<String>,
    pub(crate) identity: Option<RelayCallerIdentity>,
    pub(crate) allowed_actions: Vec<RelayAction>,
    pub(crate) allowed_targets: Option<Vec<String>>,
    pub(crate) daemon_registration: Option<DaemonRegistration>,
    pub(crate) client_daemon_key: Option<DaemonKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DaemonKey {
    pub(crate) realm_id: String,
    pub(crate) daemon_id: String,
}

const RELAY_ROUTE_SHARD_COUNT: usize = 64;

#[derive(Debug)]
struct ShardedRouteMap<K, V> {
    shards: Box<[StdRwLock<HashMap<K, V>>]>,
}

impl<K, V> Default for ShardedRouteMap<K, V> {
    fn default() -> Self {
        Self {
            shards: (0..RELAY_ROUTE_SHARD_COUNT)
                .map(|_| StdRwLock::new(HashMap::new()))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        }
    }
}

impl<K, V> ShardedRouteMap<K, V>
where
    K: Clone + Eq + Hash,
    V: Clone,
{
    fn shard_index(key: &K) -> usize {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        (hasher.finish() as usize) % RELAY_ROUTE_SHARD_COUNT
    }

    fn get(&self, key: &K) -> Option<V> {
        self.shards[Self::shard_index(key)]
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    fn insert(&self, key: K, value: V) {
        self.shards[Self::shard_index(&key)]
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, value);
    }

    fn remove(&self, key: &K) -> Option<V> {
        self.shards[Self::shard_index(key)]
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key)
    }

    fn remove_if(&self, key: &K, predicate: impl FnOnce(&V) -> bool) -> Option<V> {
        let mut shard = self.shards[Self::shard_index(key)]
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shard.get(key).is_some_and(predicate) {
            shard.remove(key)
        } else {
            None
        }
    }

    fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|shard| {
                shard
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .len()
            })
            .sum()
    }

    fn values(&self) -> Vec<V> {
        self.shards
            .iter()
            .flat_map(|shard| {
                shard
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .values()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn drain_where(&self, predicate: impl Fn(&V) -> bool) -> Vec<V> {
        let mut removed = Vec::new();
        for shard in self.shards.iter() {
            let mut shard = shard
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let keys = shard
                .iter()
                .filter(|(_, value)| predicate(value))
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            removed.extend(keys.into_iter().filter_map(|key| shard.remove(&key)));
        }
        removed
    }
}

impl<V: Clone> ShardedRouteMap<String, V> {
    fn get_str(&self, key: &str) -> Option<V> {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        self.shards[(hasher.finish() as usize) % RELAY_ROUTE_SHARD_COUNT]
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    fn remove_str(&self, key: &str) -> Option<V> {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        self.shards[(hasher.finish() as usize) % RELAY_ROUTE_SHARD_COUNT]
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveEventRoute {
    pub(crate) scope: Arc<str>,
    pub(crate) daemon_key: DaemonKey,
    pub(crate) client_sender: RelaySender,
}

#[derive(Debug, Default)]
pub(crate) struct RelayRouteIndex {
    daemon_senders: ShardedRouteMap<DaemonKey, RelaySender>,
    client_senders: ShardedRouteMap<SocketAddr, RelaySender>,
    subscriptions: ShardedRouteMap<String, ActiveEventRoute>,
    pending_client_requests: ShardedRouteMap<String, PendingClientRequest>,
    pending_daemon_requests: ShardedRouteMap<String, PendingDaemonPeerRequest>,
}

impl RelayRouteIndex {
    pub(crate) fn daemon_sender(&self, daemon_key: &DaemonKey) -> Option<RelaySender> {
        self.daemon_senders.get(daemon_key)
    }

    pub(crate) fn set_daemon_sender(&self, daemon_key: DaemonKey, sender: RelaySender) {
        self.daemon_senders.insert(daemon_key, sender);
    }

    pub(crate) fn remove_daemon_sender(&self, daemon_key: &DaemonKey) {
        self.daemon_senders.remove(daemon_key);
    }

    pub(crate) fn set_client_sender(&self, peer_addr: SocketAddr, sender: RelaySender) {
        self.client_senders.insert(peer_addr, sender);
    }

    pub(crate) fn client_sender(&self, peer_addr: &SocketAddr) -> Option<RelaySender> {
        self.client_senders.get(peer_addr)
    }

    pub(crate) fn remove_client_sender(&self, peer_addr: &SocketAddr) {
        self.client_senders.remove(peer_addr);
    }

    pub(crate) fn set_subscription(&self, subscription_id: String, route: ActiveEventRoute) {
        self.subscriptions.insert(subscription_id, route);
    }

    pub(crate) fn subscription(&self, subscription_id: &str) -> Option<ActiveEventRoute> {
        self.subscriptions.get_str(subscription_id)
    }

    /// The scope of this acknowledged route when it belongs to this socket: the writer's
    /// scheduling hint (display streams) and its byte metering. A foreign sender or an
    /// ordinary terminal subscription never gains display bypass.
    pub(crate) fn scope_for_sender(
        &self,
        subscription_id: &str,
        sender: &RelaySender,
    ) -> Option<Arc<str>> {
        self.subscription(subscription_id)
            .filter(|route| route.client_sender.same_channel(sender))
            .map(|route| route.scope)
    }

    fn subscription_queue_pressure(&self) -> (usize, usize) {
        self.subscriptions.values().into_iter().fold(
            (0, 0),
            |(pressured_count, max_depth), route| {
                let depth = route.client_sender.queued_messages();
                (
                    pressured_count + usize::from(depth > 0),
                    max_depth.max(depth),
                )
            },
        )
    }

    pub(crate) fn remove_subscription(&self, subscription_id: &str) {
        self.subscriptions.remove_str(subscription_id);
    }

    pub(crate) fn insert_pending_client(
        &self,
        relay_request_id: String,
        pending: PendingClientRequest,
    ) {
        self.pending_client_requests
            .insert(relay_request_id, pending);
    }

    pub(crate) fn remove_pending_client(
        &self,
        relay_request_id: &str,
    ) -> Option<PendingClientRequest> {
        self.pending_client_requests.remove_str(relay_request_id)
    }

    pub(crate) fn take_pending_client_if(
        &self,
        relay_request_id: &str,
        predicate: impl FnOnce(&PendingClientRequest) -> bool,
    ) -> Option<PendingClientRequest> {
        let key = relay_request_id.to_string();
        self.pending_client_requests.remove_if(&key, predicate)
    }

    pub(crate) fn pending_clients(&self) -> Vec<PendingClientRequest> {
        self.pending_client_requests.values()
    }

    pub(crate) fn drain_pending_clients_where(
        &self,
        predicate: impl Fn(&PendingClientRequest) -> bool,
    ) -> Vec<PendingClientRequest> {
        self.pending_client_requests.drain_where(predicate)
    }

    pub(crate) fn insert_pending_daemon(
        &self,
        relay_request_id: String,
        pending: PendingDaemonPeerRequest,
    ) {
        self.pending_daemon_requests
            .insert(relay_request_id, pending);
    }

    pub(crate) fn remove_pending_daemon(
        &self,
        relay_request_id: &str,
    ) -> Option<PendingDaemonPeerRequest> {
        self.pending_daemon_requests.remove_str(relay_request_id)
    }

    pub(crate) fn take_pending_daemon_if(
        &self,
        relay_request_id: &str,
        predicate: impl FnOnce(&PendingDaemonPeerRequest) -> bool,
    ) -> Option<PendingDaemonPeerRequest> {
        let key = relay_request_id.to_string();
        self.pending_daemon_requests.remove_if(&key, predicate)
    }

    pub(crate) fn drain_pending_daemons_where(
        &self,
        predicate: impl Fn(&PendingDaemonPeerRequest) -> bool,
    ) -> Vec<PendingDaemonPeerRequest> {
        self.pending_daemon_requests.drain_where(predicate)
    }

    pub(crate) fn pending_request_count(&self) -> usize {
        self.pending_client_requests.len() + self.pending_daemon_requests.len()
    }
}

impl DaemonKey {
    pub(crate) fn new(realm_id: impl Into<String>, daemon_id: impl Into<String>) -> Self {
        Self {
            realm_id: realm_id.into(),
            daemon_id: daemon_id.into(),
        }
    }
}

pub(crate) fn daemon_registration_is_kernel_target(registration: &DaemonRegistration) -> bool {
    capabilities_name_kernel_target(&registration.capabilities)
}

/// A kernel itself, not a temporary peer connection one opened.
pub(crate) fn capabilities_name_kernel_target(capabilities: &[String]) -> bool {
    capabilities
        .iter()
        .any(|capability| capability == "kernel_websocket" || capability == "kernel_ws")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedPeer {
    pub role: RelayConnectionRole,
    pub identity: Option<RelayCallerIdentity>,
    pub daemon_registration: Option<DaemonRegistration>,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingClientRequest {
    pub(crate) client_addr: SocketAddr,
    pub(crate) client_request_id: String,
    pub(crate) daemon_key: DaemonKey,
    pub(crate) kind: PendingRequestKind,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingDaemonPeerRequest {
    pub(crate) requester_daemon_key: DaemonKey,
    pub(crate) requester_request_id: String,
    pub(crate) target_daemon_key: DaemonKey,
}

#[derive(Debug, Clone)]
pub(crate) enum PendingRequestKind {
    Request,
    Subscribe {
        scope: Arc<str>,
        subscription_id: String,
        client_public_key: String,
    },
    Unsubscribe {
        subscription_id: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveSubscription {
    pub(crate) client_addr: SocketAddr,
    pub(crate) daemon_key: DaemonKey,
    pub(crate) client_public_key: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayBackpressureMetrics {
    pub target_queue_full_count: u64,
    pub slow_subscription_close_count: u64,
    /// Connections closed with "try again later" because they could not keep up.
    pub receiver_backlog_close_count: u64,
    /// Messages dropped because their receiver was too far behind.
    pub dropped_reply_count: u64,
    /// The most bytes any one connection has had queued.
    pub queued_bytes_high_water: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DisplayTunnelRegistration {
    pub(crate) daemon_key: DaemonKey,
    pub(crate) expires_at_ms: u64,
    pub(crate) capabilities: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum DisplayTunnelLookup {
    Active {
        daemon_key: DaemonKey,
        daemon_sender: Option<RelaySender>,
        capabilities: Vec<String>,
    },
    Expired,
    Missing,
}

#[derive(Debug, Clone)]
pub(crate) enum DisplayStreamEvent {
    ResponseStart {
        status: u16,
        headers: Vec<RelayDisplayTunnelHeader>,
    },
    Chunk {
        data: String,
        message_kind: Option<String>,
    },
    Close {
        error: Option<RelayError>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct PendingDisplayStream {
    pub(crate) daemon_key: DaemonKey,
    pub(crate) sender: DisplayStreamSender,
}

/// How long a refused registration of a kernel too old for this relay stays listed. Such a
/// kernel retries at least once a minute, so a stopped one leaves the list within this time.
pub(crate) const UPDATE_NEEDED_KERNEL_TTL: Duration = Duration::from_secs(150);

/// A kernel the relay refused because its registration is older than the relay reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateNeededKernel {
    pub(crate) machine_id: String,
    pub(crate) machine_alias: Option<String>,
    pub(crate) local_protocol: Option<u32>,
    pub(crate) refused_at: Instant,
}

#[derive(Debug)]
pub struct RelayRegistry {
    pub(crate) peers: BTreeMap<SocketAddr, PeerHandle>,
    pub(crate) daemons: BTreeMap<DaemonKey, DaemonRegistration>,
    /// Never routable: only machine lists read it, so clients can show Update needed.
    update_needed_kernels: BTreeMap<DaemonKey, UpdateNeededKernel>,
    pub(crate) daemon_peers: BTreeMap<DaemonKey, SocketAddr>,
    pub(crate) subscriptions: BTreeMap<String, ActiveSubscription>,
    pub(crate) display_tunnels: BTreeMap<String, DisplayTunnelRegistration>,
    pub(crate) pending_display_streams: BTreeMap<String, PendingDisplayStream>,
    backpressure_metrics: RelayBackpressureMetrics,
    routes: Arc<RelayRouteIndex>,
}

impl Default for RelayRegistry {
    fn default() -> Self {
        Self {
            peers: BTreeMap::new(),
            daemons: BTreeMap::new(),
            update_needed_kernels: BTreeMap::new(),
            daemon_peers: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
            display_tunnels: BTreeMap::new(),
            pending_display_streams: BTreeMap::new(),
            backpressure_metrics: RelayBackpressureMetrics::default(),
            routes: Arc::new(RelayRouteIndex::default()),
        }
    }
}

impl RelayRegistry {
    pub(crate) fn route_index(&self) -> Arc<RelayRouteIndex> {
        Arc::clone(&self.routes)
    }
    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn daemon_count(&self) -> usize {
        self.daemons.len()
    }

    pub fn daemon(&self, daemon_id: &str) -> Option<&DaemonRegistration> {
        self.daemon_in_realm(DEFAULT_RELAY_REALM_ID, daemon_id)
    }

    pub fn daemon_in_realm(&self, realm_id: &str, daemon_id: &str) -> Option<&DaemonRegistration> {
        self.daemons
            .get(&DaemonKey::new(realm_id.to_string(), daemon_id.to_string()))
    }

    pub fn pending_request_count(&self) -> usize {
        self.routes.pending_request_count()
    }

    pub fn subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    pub fn subscription_queue_pressure(&self) -> (usize, usize) {
        self.routes.subscription_queue_pressure()
    }

    pub fn display_tunnel_count(&self) -> usize {
        self.display_tunnels.len()
    }

    pub fn backpressure_metrics(&self) -> RelayBackpressureMetrics {
        self.backpressure_metrics
    }

    pub(crate) fn record_target_queue_full(&mut self) {
        self.backpressure_metrics.target_queue_full_count = self
            .backpressure_metrics
            .target_queue_full_count
            .saturating_add(1);
    }

    /// What an ended connection's queue went through.
    pub(crate) fn record_connection_queue(&mut self, stats: QueueStats) {
        let metrics = &mut self.backpressure_metrics;
        metrics.receiver_backlog_close_count += u64::from(stats.backlog_closed);
        metrics.dropped_reply_count += stats.dropped_replies;
        metrics.queued_bytes_high_water = metrics
            .queued_bytes_high_water
            .max(stats.queued_bytes_high_water as u64);
    }

    pub(crate) fn record_slow_subscription_close(&mut self) {
        self.backpressure_metrics.slow_subscription_close_count = self
            .backpressure_metrics
            .slow_subscription_close_count
            .saturating_add(1);
    }

    pub(crate) fn register_display_tunnel(
        &mut self,
        daemon_key: DaemonKey,
        tunnel_id: String,
        expires_at_ms: u64,
        capabilities: Vec<String>,
    ) -> bool {
        if self
            .display_tunnels
            .get(&tunnel_id)
            .is_some_and(|entry| entry.daemon_key != daemon_key)
        {
            return false;
        }
        self.display_tunnels.insert(
            tunnel_id,
            DisplayTunnelRegistration {
                daemon_key,
                expires_at_ms,
                capabilities,
            },
        );
        true
    }

    pub(crate) fn revoke_display_tunnel(&mut self, tunnel_id: &str) -> bool {
        self.display_tunnels.remove(tunnel_id).is_some()
    }

    pub(crate) fn display_tunnel(
        &self,
        tunnel_id: &str,
        now_ms: u64,
    ) -> Option<&DisplayTunnelRegistration> {
        self.display_tunnels
            .get(tunnel_id)
            .filter(|registration| registration.expires_at_ms > now_ms)
    }

    pub(crate) fn display_tunnel_lookup(
        &self,
        tunnel_id: &str,
        now_ms: u64,
    ) -> DisplayTunnelLookup {
        let Some(registration) = self.display_tunnels.get(tunnel_id) else {
            return DisplayTunnelLookup::Missing;
        };
        if registration.expires_at_ms <= now_ms {
            return DisplayTunnelLookup::Expired;
        }
        DisplayTunnelLookup::Active {
            daemon_key: registration.daemon_key.clone(),
            daemon_sender: self.resolve_daemon_sender(&registration.daemon_key),
            capabilities: registration.capabilities.clone(),
        }
    }

    pub(crate) fn prune_expired_display_tunnels(&mut self, now_ms: u64) -> usize {
        let before = self.display_tunnels.len();
        self.display_tunnels
            .retain(|_, registration| registration.expires_at_ms > now_ms);
        before.saturating_sub(self.display_tunnels.len())
    }

    pub(crate) fn remove_display_tunnels_for_daemon(&mut self, daemon_key: &DaemonKey) -> usize {
        let before = self.display_tunnels.len();
        self.display_tunnels
            .retain(|_, registration| registration.daemon_key != *daemon_key);
        before.saturating_sub(self.display_tunnels.len())
    }

    pub(crate) fn remove_display_streams_for_daemon(
        &mut self,
        daemon_key: &DaemonKey,
    ) -> Vec<DisplayStreamSender> {
        let doomed_stream_ids = self
            .pending_display_streams
            .iter()
            .filter(|(_, stream)| stream.daemon_key == *daemon_key)
            .map(|(stream_id, _)| stream_id.clone())
            .collect::<Vec<_>>();
        doomed_stream_ids
            .into_iter()
            .filter_map(|stream_id| {
                self.pending_display_streams
                    .remove(&stream_id)
                    .map(|stream| stream.sender)
            })
            .collect()
    }

    pub(crate) fn resolve_daemon_sender(&self, daemon_key: &DaemonKey) -> Option<RelaySender> {
        let registration = self.daemons.get(daemon_key)?;
        let peer_addr = self.daemon_peers.get(daemon_key)?;
        let peer = self.peers.get(peer_addr)?;
        if peer.role == RelayConnectionRole::Daemon
            && peer.realm_id.as_deref() == Some(daemon_key.realm_id.as_str())
            && peer
                .daemon_registration
                .as_ref()
                .map(|candidate| candidate.daemon_id.as_str())
                == Some(registration.daemon_id.as_str())
        {
            Some(peer.sender.clone())
        } else {
            None
        }
    }

    pub(crate) fn live_daemon_sender(&self, daemon_key: &DaemonKey) -> Option<RelaySender> {
        self.resolve_daemon_sender(daemon_key)?;
        self.routes.daemon_sender(daemon_key)
    }

    pub(crate) fn insert_pending_display_stream(
        &mut self,
        stream_id: String,
        daemon_key: DaemonKey,
        sender: DisplayStreamSender,
    ) {
        self.pending_display_streams
            .insert(stream_id, PendingDisplayStream { daemon_key, sender });
    }

    pub(crate) fn remove_pending_display_stream(&mut self, stream_id: &str) {
        self.pending_display_streams.remove(stream_id);
    }

    pub(crate) fn remove_display_stream_for_daemon(
        &mut self,
        stream_id: &str,
        daemon_key: &DaemonKey,
    ) -> Option<mpsc::Sender<DisplayStreamEvent>> {
        self.display_stream_sender_for_daemon(stream_id, daemon_key)?;
        self.pending_display_streams
            .remove(stream_id)
            .map(|entry| entry.sender)
    }

    pub(crate) fn display_stream_sender_for_daemon(
        &self,
        stream_id: &str,
        daemon_key: &DaemonKey,
    ) -> Option<DisplayStreamSender> {
        self.pending_display_streams
            .get(stream_id)
            .filter(|stream| stream.daemon_key == *daemon_key)
            .map(|stream| stream.sender.clone())
    }

    pub fn connected_peer(&self, peer_addr: &SocketAddr) -> Option<ConnectedPeer> {
        self.peers.get(peer_addr).map(|peer| ConnectedPeer {
            role: peer.role.clone(),
            identity: peer.identity.clone(),
            daemon_registration: peer.daemon_registration.clone(),
        })
    }

    /// Records a kernel the relay refused for its age. A live registration of the same kernel
    /// wins: the refusal is then someone else's attempt and says nothing about the kernel.
    pub(crate) fn record_update_needed_kernel(
        &mut self,
        daemon_key: DaemonKey,
        kernel: UpdateNeededKernel,
    ) {
        self.update_needed_kernels
            .retain(|_, kernel| kernel.refused_at.elapsed() < UPDATE_NEEDED_KERNEL_TTL);
        if !self.daemons.contains_key(&daemon_key) {
            self.update_needed_kernels.insert(daemon_key, kernel);
        }
    }

    /// The kernel registered: it is no longer too old.
    pub(crate) fn clear_update_needed_kernel(&mut self, daemon_key: &DaemonKey) {
        self.update_needed_kernels.remove(daemon_key);
    }

    fn update_needed_kernels_in_realm<'a>(
        &'a self,
        realm_id: &'a str,
        targets: Option<&'a [String]>,
    ) -> impl Iterator<Item = (&'a str, &'a UpdateNeededKernel)> + 'a {
        self.update_needed_kernels
            .iter()
            .filter(move |(key, kernel)| {
                key.realm_id == realm_id
                    && kernel.refused_at.elapsed() < UPDATE_NEEDED_KERNEL_TTL
                    && !self.daemons.contains_key(key)
                    && targets.is_none_or(|targets| targets.contains(&key.daemon_id))
            })
            .map(|(key, kernel)| (key.daemon_id.as_str(), kernel))
    }

    pub fn live_machines(&self) -> Vec<RelayMachinePresence> {
        self.live_machines_in_realm(DEFAULT_RELAY_REALM_ID)
    }

    pub(crate) fn live_machines_in_realm(&self, realm_id: &str) -> Vec<RelayMachinePresence> {
        self.live_machines_in_realm_with_targets(realm_id, None)
    }

    pub(crate) fn live_machines_in_realm_with_targets(
        &self,
        realm_id: &str,
        targets: Option<&[String]>,
    ) -> Vec<RelayMachinePresence> {
        let machine_names = self.machine_names_in_realm(realm_id);
        let mut grouped = BTreeMap::<String, Vec<&DaemonRegistration>>::new();
        for registration in self.daemon_registrations_in_realm(realm_id) {
            if targets.is_some_and(|targets| !targets.contains(&registration.daemon_id)) {
                continue;
            }
            grouped
                .entry(registration.machine_id.clone())
                .or_default()
                .push(registration);
        }
        let mut update_needed =
            BTreeMap::<String, (Option<String>, Vec<RelayUpdateNeededKernel>)>::new();
        for (kernel_id, kernel) in self.update_needed_kernels_in_realm(realm_id, targets) {
            let (alias, kernels) = update_needed.entry(kernel.machine_id.clone()).or_default();
            if alias.is_none() {
                alias.clone_from(&kernel.machine_alias);
            }
            kernels.push(RelayUpdateNeededKernel {
                kernel_id: kernel_id.to_string(),
                local_protocol: kernel.local_protocol,
            });
        }
        for machine_id in update_needed.keys() {
            grouped.entry(machine_id.clone()).or_default();
        }
        grouped
            .into_iter()
            .map(|(machine_id, registrations)| {
                let mut available_providers = registrations
                    .iter()
                    .flat_map(|registration| registration.available_providers.iter().cloned())
                    .collect::<Vec<_>>();
                available_providers.sort();
                available_providers.dedup();
                let provider_accounts = dedup_provider_accounts(
                    registrations
                        .iter()
                        .flat_map(|registration| registration.provider_accounts.iter().cloned()),
                );
                let (refused_alias, update_needed_kernels) =
                    update_needed.remove(&machine_id).unwrap_or_default();
                let machine_alias = machine_names
                    .get(&machine_id)
                    .map(MachineName::label)
                    .or(refused_alias);
                let (os_machine_name, machine_name_chosen) = machine_names
                    .get(&machine_id)
                    .map(|name| (name.os_machine_name.clone(), name.chosen))
                    .unwrap_or_default();
                RelayMachinePresence {
                    machine_alias,
                    os_machine_name,
                    machine_name_chosen,
                    machine_id,
                    kernel_count: registrations.len(),
                    available_providers,
                    provider_accounts,
                    update_needed_kernels,
                }
            })
            .collect()
    }

    pub fn live_kernels_for_machine(&self, machine_ref: &str) -> Vec<RelayKernelPresence> {
        self.live_kernels_for_machine_in_realm(DEFAULT_RELAY_REALM_ID, machine_ref)
    }

    pub(crate) fn live_kernels_for_machine_in_realm(
        &self,
        realm_id: &str,
        machine_ref: &str,
    ) -> Vec<RelayKernelPresence> {
        let relay_aliases = self.relay_kernel_aliases(realm_id);
        let machine_names = self.machine_names_in_realm(realm_id);
        self.daemon_registrations_in_realm(realm_id)
            .filter(|registration| {
                registration.machine_id == machine_ref
                    || relay_aliases
                        .get(&registration.daemon_id)
                        .map(String::as_str)
                        == Some(machine_ref)
                    || machine_names
                        .get(&registration.machine_id)
                        .and_then(|name| name.registered.as_deref())
                        == Some(machine_ref)
            })
            .map(|registration| Self::kernel_presence(&machine_names, registration, &relay_aliases))
            .collect()
    }

    pub fn live_kernel(&self, kernel_ref: &str) -> Option<RelayKernelPresence> {
        self.live_kernel_in_realm(DEFAULT_RELAY_REALM_ID, kernel_ref)
    }

    pub(crate) fn live_kernel_in_realm(
        &self,
        realm_id: &str,
        kernel_ref: &str,
    ) -> Option<RelayKernelPresence> {
        let relay_aliases = self.relay_kernel_aliases(realm_id);
        let machine_names = self.machine_names_in_realm(realm_id);
        self.daemon_registrations_in_realm(realm_id)
            .find(|registration| {
                registration.daemon_id == kernel_ref
                    || registration.daemon_alias.as_deref() == Some(kernel_ref)
                    || registration.kernel_alias.as_deref() == Some(kernel_ref)
                    || relay_aliases
                        .get(&registration.daemon_id)
                        .map(String::as_str)
                        == Some(kernel_ref)
            })
            .map(|registration| Self::kernel_presence(&machine_names, registration, &relay_aliases))
    }

    fn kernel_presence(
        machine_names: &BTreeMap<String, MachineName>,
        registration: &DaemonRegistration,
        relay_aliases: &BTreeMap<String, String>,
    ) -> RelayKernelPresence {
        RelayKernelPresence {
            kernel_id: registration.daemon_id.clone(),
            machine_id: registration.machine_id.clone(),
            machine_alias: machine_names
                .get(&registration.machine_id)
                .map(MachineName::label),
            relay_alias: relay_aliases.get(&registration.daemon_id).cloned(),
            kernel_alias: registration
                .kernel_alias
                .clone()
                .or_else(|| registration.daemon_alias.clone()),
            available_providers: registration.available_providers.clone(),
            provider_accounts: registration.provider_accounts.clone(),
            capabilities: registration.capabilities.clone(),
            accepting_remote_leases: registration.accepting_remote_leases,
            leased_agent_count: registration.leased_agent_count,
            local_session_count: registration.local_session_count,
            public_key: registration.public_key.clone(),
            local_protocol: registration.local_protocol,
            kernel_started_at_ms: Some(registration.kernel_started_at_ms)
                .filter(|started| *started != 0),
        }
    }

    fn daemon_registrations_in_realm<'a>(
        &'a self,
        realm_id: &'a str,
    ) -> impl Iterator<Item = &'a DaemonRegistration> + 'a {
        self.daemons
            .iter()
            .filter(move |(key, _)| {
                key.realm_id == realm_id && self.live_daemon_sender(key).is_some()
            })
            .map(|(_, registration)| registration)
            .filter(|registration| daemon_registration_is_kernel_target(registration))
    }

    // Machine names are registration metadata, read once per query. Numbered
    // relay aliases address kernels and change with live inventory; never
    // project them as machine names.
    fn machine_names_in_realm(&self, realm_id: &str) -> BTreeMap<String, MachineName> {
        // A name the owner chose beats the OS's name that other kernels of the computer still
        // register; among equals the oldest kernel names the machine.
        let mut names = BTreeMap::<String, (MachineName, (bool, u64, &str))>::new();
        for registration in self.daemon_registrations_in_realm(realm_id) {
            let order = (
                !registration.machine_name_chosen,
                normalized_kernel_started_at_ms(registration),
                registration.daemon_id.as_str(),
            );
            let (name, named_by) = names
                .entry(registration.machine_id.clone())
                .or_insert_with(|| (MachineName::default(), (true, u64::MAX, "")));
            let registered = registration
                .machine_alias
                .as_deref()
                .map(str::trim)
                .filter(|alias| !alias.is_empty());
            if let Some(alias) =
                registered.filter(|_| name.registered.is_none() || order < *named_by)
            {
                name.registered = Some(alias.to_string());
                name.chosen = registration.machine_name_chosen;
                *named_by = order;
            }
            if name.os_machine_name.is_none() {
                name.os_machine_name = registration
                    .os_machine_name
                    .clone()
                    .filter(|os| !os.trim().is_empty());
            }
            if name.os_name.is_none() {
                name.os_name = registration
                    .os_name
                    .clone()
                    .filter(|os| !os.trim().is_empty());
            }
        }
        names
            .into_iter()
            .map(|(id, (name, _))| (id, name))
            .collect()
    }

    /// What a kernel is called in this relay's lists: its computer's name, "-2", "-3" for
    /// the computer's later kernels in start order, and the end of the machine ID only when
    /// two computers share a name. A relay keeps no history, so the numbers follow the
    /// kernels registered now; Cloud keeps them for the life of a kernel.
    fn relay_kernel_aliases(&self, realm_id: &str) -> BTreeMap<String, String> {
        let machine_names = self.machine_names_in_realm(realm_id);
        let mut registrations = self
            .daemon_registrations_in_realm(realm_id)
            .collect::<Vec<_>>();
        registrations.sort_by(|left, right| {
            normalized_kernel_started_at_ms(left)
                .cmp(&normalized_kernel_started_at_ms(right))
                .then_with(|| left.daemon_id.cmp(&right.daemon_id))
        });
        let mut machines_by_name = BTreeMap::<String, BTreeSet<&str>>::new();
        for registration in &registrations {
            let name = machine_names
                .get(&registration.machine_id)
                .map(MachineName::label)
                .unwrap_or_default();
            machines_by_name
                .entry(name)
                .or_default()
                .insert(registration.machine_id.as_str());
        }
        let mut kernels_seen = BTreeMap::<&str, usize>::new();
        registrations
            .into_iter()
            .map(|registration| {
                let name = machine_names
                    .get(&registration.machine_id)
                    .map(MachineName::label)
                    .unwrap_or_default();
                let ordinal = kernels_seen
                    .entry(registration.machine_id.as_str())
                    .or_default();
                *ordinal += 1;
                let mut label = name.clone();
                if *ordinal > 1 {
                    label = format!("{label}-{ordinal}");
                }
                let computers = &machines_by_name[&name];
                if computers.len() > 1 {
                    label = format!(
                        "{label} ({})",
                        distinct_id_suffix(&registration.machine_id, computers)
                    );
                }
                (registration.daemon_id.clone(), label)
            })
            .collect()
    }
}

/// The end of `machine_id`, at least four characters, that no other computer in `group` shares.
fn distinct_id_suffix(machine_id: &str, group: &BTreeSet<&str>) -> String {
    let tail = |id: &str, length: usize| -> String {
        let digits = id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<Vec<_>>();
        digits[digits.len().saturating_sub(length)..]
            .iter()
            .collect::<String>()
            .to_uppercase()
    };
    let longest = group.iter().map(|id| id.len()).max().unwrap_or(4);
    (4..=longest.max(4))
        .find(|length| {
            let own = tail(machine_id, *length);
            group
                .iter()
                .filter(|other| **other != machine_id)
                .all(|other| tail(other, *length) != own)
        })
        .map(|length| tail(machine_id, length))
        .unwrap_or_else(|| tail(machine_id, longest))
}

/// What a machine is called: its registered name, else a plain label.
#[derive(Default)]
struct MachineName {
    registered: Option<String>,
    /// The owner chose `registered`.
    chosen: bool,
    /// The OS's own name for the computer.
    os_machine_name: Option<String>,
    os_name: Option<String>,
}

impl MachineName {
    fn label(&self) -> String {
        match (&self.registered, &self.os_name) {
            (Some(name), _) => name.clone(),
            (None, Some(os)) => format!("{} computer", os.trim()),
            (None, None) => "Unnamed computer".to_string(),
        }
    }
}

fn dedup_provider_accounts(
    accounts: impl IntoIterator<Item = RelayProviderAccountSummary>,
) -> Vec<RelayProviderAccountSummary> {
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for account in accounts {
        let key = (
            account.provider.clone(),
            account.alias.clone(),
            account.email.clone(),
            account.account_id.clone(),
            account.auth_type.clone(),
            account.state.clone(),
        );
        if seen.insert(key) {
            deduped.push(account);
        }
    }
    deduped.sort_by(|left, right| {
        (
            left.provider.as_str(),
            left.alias.as_deref().unwrap_or(""),
            left.email.as_deref().unwrap_or(""),
            left.account_id.as_deref().unwrap_or(""),
        )
            .cmp(&(
                right.provider.as_str(),
                right.alias.as_deref().unwrap_or(""),
                right.email.as_deref().unwrap_or(""),
                right.account_id.as_deref().unwrap_or(""),
            ))
    });
    deduped
}

fn normalized_kernel_started_at_ms(registration: &DaemonRegistration) -> u64 {
    if registration.kernel_started_at_ms == 0 {
        u64::MAX
    } else {
        registration.kernel_started_at_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn route_index_resolves_packet_paths_without_registry_state() {
        let routes = RelayRouteIndex::default();
        let daemon_key = DaemonKey::new("realm-1", "daemon-1");
        let (daemon_sender, _daemon_receiver) = RelaySender::detached_channel(1);
        let (client_sender, _client_receiver) = RelaySender::detached_channel(1);
        let client_addr = "127.0.0.1:41001".parse().expect("client address");

        routes.set_daemon_sender(daemon_key.clone(), daemon_sender.clone());
        routes.set_client_sender(client_addr, client_sender.clone());
        routes.set_subscription(
            "subscription-1".to_string(),
            ActiveEventRoute {
                scope: "session".into(),
                daemon_key: daemon_key.clone(),
                client_sender,
            },
        );

        assert!(routes.daemon_sender(&daemon_key).is_some());
        assert!(routes.client_sender(&client_addr).is_some());
        assert_eq!(
            routes
                .subscription("subscription-1")
                .expect("event route")
                .daemon_key,
            daemon_key
        );
        routes.remove_subscription("subscription-1");
        routes.remove_client_sender(&client_addr);
        routes.remove_daemon_sender(&daemon_key);
        assert!(routes.subscription("subscription-1").is_none());
        assert!(routes.client_sender(&client_addr).is_none());
        assert!(routes.daemon_sender(&daemon_key).is_none());
    }

    #[tokio::test]
    async fn route_index_reports_live_subscription_queue_pressure() {
        let routes = RelayRouteIndex::default();
        let daemon_key = DaemonKey::new("realm-1", "daemon-1");
        let (client_sender, mut client_receiver) = RelaySender::detached_channel(4);
        routes.set_subscription(
            "subscription-1".to_string(),
            ActiveEventRoute {
                scope: "session".into(),
                daemon_key,
                client_sender: client_sender.clone(),
            },
        );

        assert_eq!(routes.subscription_queue_pressure(), (0, 0));
        client_sender
            .try_send(Message::Text("queued".into()))
            .expect("event should queue");
        assert_eq!(routes.subscription_queue_pressure(), (1, 1));
        client_receiver.recv().await.expect("event should drain");
        assert_eq!(routes.subscription_queue_pressure(), (0, 0));
    }

    #[test]
    fn display_tunnels_are_scoped_to_daemon_and_expire() {
        let mut registry = RelayRegistry::default();
        let daemon_key = DaemonKey::new("realm-1", "daemon-1");
        registry.register_display_tunnel(
            daemon_key.clone(),
            "tunnel-1".to_string(),
            1_000,
            vec!["view".to_string(), "keyboard".to_string()],
        );

        let tunnel = registry
            .display_tunnel("tunnel-1", 999)
            .expect("unexpired tunnel should resolve");
        assert_eq!(tunnel.daemon_key, daemon_key);
        assert_eq!(tunnel.capabilities, vec!["view", "keyboard"]);
        assert!(registry.display_tunnel("tunnel-1", 1_000).is_none());

        registry.prune_expired_display_tunnels(1_000);
        assert_eq!(registry.display_tunnel_count(), 0);
    }

    #[test]
    fn display_tunnels_revoke_and_disconnect_with_their_daemon() {
        let mut registry = RelayRegistry::default();
        let daemon_a = DaemonKey::new("realm-1", "daemon-a");
        let daemon_b = DaemonKey::new("realm-1", "daemon-b");
        registry.register_display_tunnel(daemon_a.clone(), "a-1".to_string(), 10_000, Vec::new());
        registry.register_display_tunnel(daemon_a.clone(), "a-2".to_string(), 10_000, Vec::new());
        registry.register_display_tunnel(daemon_b.clone(), "b-1".to_string(), 10_000, Vec::new());

        assert!(registry.revoke_display_tunnel("a-1"));
        assert!(!registry.revoke_display_tunnel("missing"));
        assert_eq!(registry.display_tunnel_count(), 2);

        assert_eq!(registry.remove_display_tunnels_for_daemon(&daemon_a), 1);
        assert!(registry.display_tunnel("a-2", 1).is_none());
        assert!(registry.display_tunnel("b-1", 1).is_some());
    }
    #[test]
    fn display_tunnel_collision_preserves_owner_and_allows_owner_renewal() {
        let mut registry = RelayRegistry::default();
        let owner = DaemonKey::new("realm-a", "owner");
        registry.register_display_tunnel(owner.clone(), "shared".into(), 1000, vec!["view".into()]);
        for foreign in [
            DaemonKey::new("realm-a", "other"),
            DaemonKey::new("realm-b", "owner"),
        ] {
            registry.register_display_tunnel(
                foreign,
                "shared".into(),
                2000,
                vec!["foreign".into()],
            );
            let entry = registry.display_tunnel("shared", 1).unwrap();
            assert_eq!(entry.daemon_key, owner);
            assert_eq!(entry.expires_at_ms, 1000);
            assert_eq!(entry.capabilities, vec!["view"]);
        }
        registry.register_display_tunnel(
            owner.clone(),
            "shared".into(),
            3000,
            vec!["renewed".into()],
        );
        assert_eq!(
            registry.display_tunnel("shared", 1).unwrap().expires_at_ms,
            3000
        );
    }
}

#[cfg(test)]
mod display_scheduling_tests {
    use super::*;

    fn display_for_sender(routes: &RelayRouteIndex, id: &str, sender: &RelaySender) -> bool {
        routes
            .scope_for_sender(id, sender)
            .is_some_and(|scope| crate::frame_transport::is_display_scope(Some(&scope)))
    }
    #[test]
    fn mp08_mp10_mp11_only_own_acknowledged_display_route_can_bypass() {
        let routes = RelayRouteIndex::default();
        let (own, _rx) = RelaySender::detached_channel(8);
        let (foreign, _rx2) = RelaySender::detached_channel(8);
        assert!(!display_for_sender(&routes, "display", &own));
        routes.set_subscription(
            "display".into(),
            ActiveEventRoute {
                scope: "session".into(),
                daemon_key: DaemonKey::new("realm", "kernel"),
                client_sender: own.clone(),
            },
        );
        assert!(!display_for_sender(&routes, "display", &own));
        routes.set_subscription(
            "display".into(),
            ActiveEventRoute {
                scope: crate::frame_transport::DISPLAY_EVENT_SCOPE.into(),
                daemon_key: DaemonKey::new("realm", "kernel"),
                client_sender: own.clone(),
            },
        );
        assert!(display_for_sender(&routes, "display", &own));
        assert!(!display_for_sender(&routes, "display", &foreign));
        routes.remove_subscription("display");
        assert!(!display_for_sender(&routes, "display", &own));
    }
}
