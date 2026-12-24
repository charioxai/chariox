//! Narrow port traits decoupling `chariox-kernel-base` from the upper
//! `transport::relay_client` implementation.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use chariox_relay::protocol::{ClientTarget, RelayEnvelope, RelayKernelPresence};

use crate::config::DaemonConfig;
use crate::error::DaemonError;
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
        let connected = self
            .connected
            .load(std::sync::atomic::Ordering::Acquire);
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
        NoopRelayPeerPort.send_via_connected_relay_authorized(
            config, target, request, timeout, authorize,
        )
    }

    fn send_via_temporary_connection_authorized<'a>(
        &'a self,
        config: &'a DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> RelayFuture<'a, Result<RelayPeerResponse, DaemonError>> {
        NoopRelayPeerPort.send_via_temporary_connection_authorized(
            config, target, request, timeout, authorize,
        )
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
        NoopRelayPeerPort.send_leased_worker_request_authorized(
            config, target, request, timeout, authorize,
        )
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
