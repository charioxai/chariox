//! Narrow port traits decoupling `chariox-kernel-base` from the upper
//! `transport::relay_client` implementation.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chariox_relay::protocol::{
    ClientTarget, RelayDisplayTunnelRegistration, RelayEnvelope, RelayKernelPresence,
};

use crate::app::DaemonApp;
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::runtime::projection::{
    DaemonConfigProjectionStore, RemoteRelayInventoryProjectionStore,
};
use crate::runtime::relay_peer_authority::RelayPeerAuthority;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

pub type RelayFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Established relay connection able to answer metadata queries without opening a new socket.
pub trait RelayMetadataPort: Send + Sync {
    fn query<'a>(
        &'a self,
        relay_url: &'a str,
        request: RelayEnvelope,
        wait: Duration,
    ) -> RelayFuture<'a, Result<Option<RelayEnvelope>, DaemonError>>;
}

/// Outbound relay peer operations invoked by lower kernel services (`managed_context`,
/// `remote_agent_binding`, `prompt_commands::remote`) and held by `DaemonApp`.
pub trait RelayPeerPort: Send + Sync {
    fn is_connected(&self) -> RelayFuture<'_, bool>;

    fn send_to_known_kernel<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        target_public_key: &'a str,
        request: RelayPeerRequest,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn discover_paired_worker<'a>(
        &'a self,
        config: &'a DaemonConfig,
        kernel_ref: &'a str,
    ) -> RelayFuture<'a, Result<Option<RelayKernelPresence>, DaemonError>>;

    fn send_via_connected_relay_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn send_via_temporary_connection_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn send_via_temporary_connection<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn send_leased_worker_request_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn direct_worker<'a>(
        &'a self,
        kernel_ref: &'a str,
    ) -> RelayFuture<'a, Option<RelayKernelPresence>>;

    fn claim_connected_peer_public_key<'a>(
        &'a self,
        relay_url: &'a str,
        kernel_id: &'a str,
        public_key: &'a str,
    ) -> RelayFuture<'a, bool>;

    fn as_any(&self) -> &dyn Any;
}

/// Disconnected placeholder used when `chariox-kernel-base` runs standalone unit tests
/// without the upper `relay_client` registered.
#[derive(Debug, Default)]
pub struct NoopRelayPeerPort;

fn unavailable(operation: &'static str) -> DaemonError {
    DaemonError::LocalTransport {
        operation,
        message: "relay client transport is not attached to this kernel instance".to_string(),
    }
}

impl RelayPeerPort for NoopRelayPeerPort {
    fn is_connected(&self) -> RelayFuture<'_, bool> {
        Box::pin(async { false })
    }

    fn send_to_known_kernel<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _target_public_key: &'a str,
        _request: RelayPeerRequest,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send peer request to known kernel")) })
    }

    fn discover_paired_worker<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _kernel_ref: &'a str,
    ) -> RelayFuture<'a, Result<Option<RelayKernelPresence>, DaemonError>> {
        Box::pin(async { Ok(None) })
    }

    fn send_via_connected_relay_authorized<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: Duration,
        _authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send peer request via connected relay")) })
    }

    fn send_via_temporary_connection_authorized<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: Duration,
        _authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send peer request via temporary connection")) })
    }

    fn send_via_temporary_connection<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send peer request via temporary connection")) })
    }

    fn send_leased_worker_request_authorized<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: Duration,
        _authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send leased worker request")) })
    }

    fn direct_worker<'a>(
        &'a self,
        _kernel_ref: &'a str,
    ) -> RelayFuture<'a, Option<RelayKernelPresence>> {
        Box::pin(async { None })
    }

    fn claim_connected_peer_public_key<'a>(
        &'a self,
        _relay_url: &'a str,
        _kernel_id: &'a str,
        _public_key: &'a str,
    ) -> RelayFuture<'a, bool> {
        Box::pin(async { true })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub struct TestRelayPeerPort {
    connected: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "test-support"))]
impl TestRelayPeerPort {
    pub fn set_connected(&self, connected: bool) {
        self.connected
            .store(connected, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl RelayPeerPort for TestRelayPeerPort {
    fn is_connected(&self) -> RelayFuture<'_, bool> {
        let connected = self.connected.load(std::sync::atomic::Ordering::Acquire);
        Box::pin(async move { connected })
    }

    fn send_to_known_kernel<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        target_public_key: &'a str,
        request: RelayPeerRequest,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        NoopRelayPeerPort.send_to_known_kernel(config, target, target_public_key, request)
    }

    fn discover_paired_worker<'a>(
        &'a self,
        config: &'a DaemonConfig,
        kernel_ref: &'a str,
    ) -> RelayFuture<'a, Result<Option<RelayKernelPresence>, DaemonError>> {
        NoopRelayPeerPort.discover_paired_worker(config, kernel_ref)
    }

    fn send_via_connected_relay_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        NoopRelayPeerPort
            .send_via_connected_relay_authorized(config, target, request, timeout, authorize)
    }

    fn send_via_temporary_connection_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        NoopRelayPeerPort
            .send_via_temporary_connection_authorized(config, target, request, timeout, authorize)
    }

    fn send_via_temporary_connection<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        NoopRelayPeerPort.send_via_temporary_connection(config, target, request)
    }

    fn send_leased_worker_request_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        NoopRelayPeerPort
            .send_leased_worker_request_authorized(config, target, request, timeout, authorize)
    }

    fn direct_worker<'a>(
        &'a self,
        kernel_ref: &'a str,
    ) -> RelayFuture<'a, Option<RelayKernelPresence>> {
        NoopRelayPeerPort.direct_worker(kernel_ref)
    }

    fn claim_connected_peer_public_key<'a>(
        &'a self,
        relay_url: &'a str,
        kernel_id: &'a str,
        public_key: &'a str,
    ) -> RelayFuture<'a, bool> {
        NoopRelayPeerPort.claim_connected_peer_public_key(relay_url, kernel_id, public_key)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Target registered with the relay display tunnel registry (either an HTTP publication
/// proxy or a Selkies stream).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayDisplayTunnelTarget {
    pub tunnel_id: String,
    pub slice_id: String,
    pub kind: RelayDisplayTunnelTargetKind,
    pub expires_at_ms: u64,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayDisplayTunnelTargetKind {
    HttpProxy {
        local_base_url: String,
    },
    Selkies {
        viewer_public_key: String,
        command_program: String,
        command_args: Vec<String>,
    },
}

impl RelayDisplayTunnelTargetKind {
    pub fn local_base_url(&self) -> Option<&str> {
        match self {
            Self::HttpProxy { local_base_url } => Some(local_base_url),
            Self::Selkies { .. } => None,
        }
    }
}

impl RelayDisplayTunnelTarget {
    pub fn registration(&self) -> RelayDisplayTunnelRegistration {
        RelayDisplayTunnelRegistration {
            tunnel_id: self.tunnel_id.clone(),
            expires_at_ms: self.expires_at_ms,
            capabilities: self.capabilities.clone(),
        }
    }
}

/// A peer request whose outbound envelope has been queued on the relay sender.
/// The caller can release any ordering lane before waiting for the remote reply.
#[must_use = "the peer response must be awaited or intentionally cancelled"]
pub struct RelayPeerResponseWaiter {
    authority: Option<RelayPeerAuthority>,
    response: Pin<Box<dyn Future<Output = Result<RelayPeerResponse, DaemonError>> + Send>>,
}

impl RelayPeerResponseWaiter {
    pub fn new(
        response: impl Future<Output = Result<RelayPeerResponse, DaemonError>> + Send + 'static,
    ) -> Self {
        Self {
            authority: None,
            response: Box::pin(response),
        }
    }

    pub fn ready(response: RelayPeerResponse) -> Self {
        Self::new(std::future::ready(Ok(response)))
    }

    pub async fn await_response(self) -> Result<RelayPeerResponse, DaemonError> {
        self.response.await
    }

    pub fn with_authority(mut self, authority: RelayPeerAuthority) -> Self {
        self.authority = Some(authority);
        self
    }

    pub fn authority(&self) -> Option<&RelayPeerAuthority> {
        self.authority.as_ref()
    }

    pub async fn wait_authenticated(
        self,
    ) -> Result<(RelayPeerResponse, RelayPeerAuthority), DaemonError> {
        let authority = self.authority.ok_or_else(|| DaemonError::LocalTransport {
            operation: "authenticate peer response",
            message: "peer response has no retained target identity".into(),
        })?;
        Ok((self.response.await?, authority))
    }

    pub async fn wait(self) -> Result<RelayPeerResponse, DaemonError> {
        self.await_response().await
    }
}

/// Which relay connection (if any) a peer request uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRelayRoute {
    /// Use the primary connected relay state directly.
    PrimaryOnly,
    /// Use the connected relay (primary or slice-private) matching `config.relay_url`, failing if none.
    ConnectedForConfigOnly,
    /// Use the connected relay matching `config.relay_url`, else open a temporary connection.
    ConnectedForConfigOrTemporary,
    /// Use the connected relay matching `config` or paired worker `target`, else a temporary connection.
    ConnectedForPeerOrTemporary,
    /// Always open a temporary relay connection.
    TemporaryOnly,
}

/// Explicit timeout policy for outbound peer requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRequestTimeout {
    /// Use `Duration::from_millis(config.relay_request_timeout_ms)`.
    ConfigDefault,
    /// Explicit response deadline.
    Fixed(Duration),
    /// Wait without an upper response deadline.
    None,
}

impl PeerRequestTimeout {
    pub fn into_optional(self, config: &DaemonConfig) -> Option<Duration> {
        match self {
            Self::ConfigDefault => Some(Duration::from_millis(config.relay_request_timeout_ms)),
            Self::Fixed(duration) => Some(duration),
            Self::None => None,
        }
    }

    pub fn into_duration(self, config: &DaemonConfig) -> Duration {
        match self {
            Self::ConfigDefault | Self::None => {
                Duration::from_millis(config.relay_request_timeout_ms)
            }
            Self::Fixed(duration) => duration,
        }
    }
}

/// One port decoupling `runtime::state` from upper `transport::relay_client`.
pub trait RelayPeerClientPort: Send + Sync {
    fn is_connected(&self) -> RelayFuture<'_, bool>;

    fn is_connected_for_config<'a>(&'a self, config: &'a DaemonConfig) -> RelayFuture<'a, bool>;

    fn metadata_port(&self) -> Arc<dyn RelayMetadataPort>;

    fn send_peer_request<'a>(
        &'a self,
        route: PeerRelayRoute,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: PeerRequestTimeout,
        authorize: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn send_peer_request_authenticated<'a>(
        &'a self,
        route: PeerRelayRoute,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
    ) -> RelayFuture<'a, Result<(RelayPeerResponse, RelayPeerAuthority), DaemonError>>;

    fn send_peer_request_to_known_kernel<'a>(
        &'a self,
        route: PeerRelayRoute,
        config: &'a DaemonConfig,
        target: ClientTarget,
        target_public_key: &'a str,
        request: RelayPeerRequest,
        timeout: PeerRequestTimeout,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>>;

    fn enqueue_peer_request<'a>(
        &'a self,
        route: PeerRelayRoute,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: PeerRequestTimeout,
        authorize: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
    ) -> RelayFuture<'a, Result<RelayPeerResponseWaiter, DaemonError>>;

    /// Enqueue on an already-connected peer transport if one exists; returns `Ok(None)` when
    /// no connected transport reaches `target` so the caller can fall back separately.
    fn enqueue_connected_for_peer<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
    ) -> RelayFuture<'a, Result<Option<RelayPeerResponseWaiter>, DaemonError>>;

    fn refresh_remote_inventory_projection<'a>(
        &'a self,
        config_projection: DaemonConfigProjectionStore,
        projection: RemoteRelayInventoryProjectionStore,
    ) -> RelayFuture<'a, Result<(), DaemonError>>;

    /// Prune expired display tunnels, register `target` on the primary relay connection if
    /// connected with a valid ws/wss URL, and send `DaemonDisplayTunnelRegister`.
    /// Returns the relay URL if registered, or `None` when no connected relay accepts it.
    fn register_publication_display_tunnel<'a>(
        &'a self,
        config_projection: &'a DaemonConfigProjectionStore,
        target: RelayDisplayTunnelTarget,
        now_ms: u64,
    ) -> RelayFuture<'a, Option<String>>;

    fn ensure_slice_private_relay_home_connection<'a>(
        &'a self,
        app: Arc<tokio::sync::Mutex<DaemonApp>>,
        config_projection: &'a DaemonConfigProjectionStore,
        slice_id: &'a str,
        relay_url: String,
        relay_token: String,
    ) -> RelayFuture<'a, Result<(), DaemonError>>;

    fn stop_slice_private_relay_home_connection<'a>(
        &'a self,
        slice_id: &'a str,
    ) -> RelayFuture<'a, ()>;

    fn as_any(&self) -> &dyn Any;
}

#[derive(Debug, Default)]
pub struct NoopRelayMetadataPort;

impl RelayMetadataPort for NoopRelayMetadataPort {
    fn query<'a>(
        &'a self,
        _relay_url: &'a str,
        _request: RelayEnvelope,
        _wait: Duration,
    ) -> RelayFuture<'a, Result<Option<RelayEnvelope>, DaemonError>> {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Debug, Default)]
pub struct NoopRelayPeerClientPort;

impl RelayPeerClientPort for NoopRelayPeerClientPort {
    fn is_connected(&self) -> RelayFuture<'_, bool> {
        Box::pin(async { false })
    }

    fn is_connected_for_config<'a>(&'a self, _config: &'a DaemonConfig) -> RelayFuture<'a, bool> {
        Box::pin(async { false })
    }

    fn metadata_port(&self) -> Arc<dyn RelayMetadataPort> {
        Arc::new(NoopRelayMetadataPort)
    }

    fn send_peer_request<'a>(
        &'a self,
        _route: PeerRelayRoute,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: PeerRequestTimeout,
        _authorize: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send relay peer request")) })
    }

    fn send_peer_request_authenticated<'a>(
        &'a self,
        _route: PeerRelayRoute,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: Duration,
    ) -> RelayFuture<'a, Result<(RelayPeerResponse, RelayPeerAuthority), DaemonError>> {
        Box::pin(async { Err(unavailable("send authenticated relay peer request")) })
    }

    fn send_peer_request_to_known_kernel<'a>(
        &'a self,
        _route: PeerRelayRoute,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _target_public_key: &'a str,
        _request: RelayPeerRequest,
        _timeout: PeerRequestTimeout,
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        Box::pin(async { Err(unavailable("send peer request to known kernel")) })
    }

    fn enqueue_peer_request<'a>(
        &'a self,
        _route: PeerRelayRoute,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: PeerRequestTimeout,
        _authorize: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
    ) -> RelayFuture<'a, Result<RelayPeerResponseWaiter, DaemonError>> {
        Box::pin(async { Err(unavailable("enqueue relay peer request")) })
    }

    fn enqueue_connected_for_peer<'a>(
        &'a self,
        _config: &'a DaemonConfig,
        _target: ClientTarget,
        _request: RelayPeerRequest,
        _timeout: Duration,
    ) -> RelayFuture<'a, Result<Option<RelayPeerResponseWaiter>, DaemonError>> {
        Box::pin(async { Ok(None) })
    }

    fn refresh_remote_inventory_projection<'a>(
        &'a self,
        _config_projection: DaemonConfigProjectionStore,
        _projection: RemoteRelayInventoryProjectionStore,
    ) -> RelayFuture<'a, Result<(), DaemonError>> {
        Box::pin(async { Err(unavailable("refresh remote inventory projection")) })
    }

    fn register_publication_display_tunnel<'a>(
        &'a self,
        _config_projection: &'a DaemonConfigProjectionStore,
        _target: RelayDisplayTunnelTarget,
        _now_ms: u64,
    ) -> RelayFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    fn ensure_slice_private_relay_home_connection<'a>(
        &'a self,
        _app: Arc<tokio::sync::Mutex<DaemonApp>>,
        _config_projection: &'a DaemonConfigProjectionStore,
        _slice_id: &'a str,
        _relay_url: String,
        _relay_token: String,
    ) -> RelayFuture<'a, Result<(), DaemonError>> {
        Box::pin(async { Err(unavailable("ensure slice private relay home connection")) })
    }

    fn stop_slice_private_relay_home_connection<'a>(
        &'a self,
        _slice_id: &'a str,
    ) -> RelayFuture<'a, ()> {
        Box::pin(async {})
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
