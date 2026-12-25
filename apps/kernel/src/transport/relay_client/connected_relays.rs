// SPDX-License-Identifier: AGPL-3.0-only

//! The relay connections a home kernel holds, and the one route every
//! home-to-worker request for a leased agent takes over them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, RwLock};

use super::{
    enqueue_peer_request_via_connected_relay_authorized,
    send_peer_request_via_temporary_connection_authorized, RelayClientState,
    RelayPeerResponseWaiter,
};
use crate::transport::relay_peer::RelayPeerRequest;
use crate::DaemonError;

pub(crate) type SharedRelayClientState = Arc<RwLock<RelayClientState>>;

/// The home kernel's connection to a slice's private relay.
pub(crate) struct SlicePrivateRelayConnector {
    pub(crate) relay_url: String,
    pub(crate) state: SharedRelayClientState,
    pub(crate) shutdown_tx: tokio::sync::watch::Sender<bool>,
    pub(crate) task: std::thread::JoinHandle<()>,
}

pub(crate) type SlicePrivateRelayConnectors =
    Arc<Mutex<BTreeMap<String, SlicePrivateRelayConnector>>>;

#[derive(Clone)]
pub(crate) struct ConnectedRelays {
    pub(crate) primary: SharedRelayClientState,
    pub(crate) slice_private: SlicePrivateRelayConnectors,
}

impl ConnectedRelays {
    pub(crate) async fn state_for_config(
        &self,
        relay_config: &crate::config::DaemonConfig,
    ) -> Option<SharedRelayClientState> {
        let relay_url = relay_config.relay_url.as_deref()?;
        if self.primary.read().await.connected_relay_url().as_deref() == Some(relay_url) {
            return Some(Arc::clone(&self.primary));
        }
        let slice_states = {
            let connectors = self.slice_private.lock().await;
            connectors
                .values()
                .filter(|connector| connector.relay_url == relay_url)
                .map(|connector| Arc::clone(&connector.state))
                .collect::<Vec<_>>()
        };
        for state in slice_states {
            if state.read().await.connected_relay_url().as_deref() == Some(relay_url) {
                return Some(state);
            }
        }
        None
    }

    /// Keep a private peer on the primary transport even with no relay socket.
    /// A slice's separate connector still owns its own requests.
    pub(crate) async fn state_for_peer(
        &self,
        config: &crate::config::DaemonConfig,
        target: &chariox_relay::protocol::ClientTarget,
    ) -> Option<SharedRelayClientState> {
        if let Some(state) = self.state_for_config(config).await {
            return Some(state);
        }
        let id = target.daemon_id.as_deref()?;
        super::paired_worker(config, &self.primary, id).await?;
        Some(Arc::clone(&self.primary))
    }

    /// The relay connection that already reaches the worker (its identity and
    /// its cached peer key), else a temporary connection on the binding's
    /// relay. A temporary connection discovers the worker through relay
    /// metadata, which hosted and slice workers are not visible to.
    pub(crate) async fn enqueue_leased_worker_request_authorized(
        &self,
        config: &crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        response_timeout: Duration,
        authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
    ) -> Result<RelayPeerResponseWaiter, DaemonError> {
        match self.state_for_peer(config, &target).await {
            Some(relay_state) => {
                enqueue_peer_request_via_connected_relay_authorized(
                    config,
                    &relay_state,
                    target,
                    request,
                    response_timeout,
                    authorize,
                )
                .await
            }
            None => {
                // Temporary sockets have no shared FIFO sender with manifest
                // updates, so keep this fallback serialized through its response.
                let response = send_peer_request_via_temporary_connection_authorized(
                    config,
                    target,
                    request,
                    response_timeout,
                    authorize,
                )
                .await?;
                Ok(RelayPeerResponseWaiter::ready(response))
            }
        }
    }
}

pub(crate) fn relay_peer_port_for_state(
    primary: SharedRelayClientState,
) -> Arc<dyn crate::transport::relay_ports::RelayPeerPort> {
    Arc::new(ConnectedRelays {
        primary,
        slice_private: Arc::default(),
    })
}

pub(crate) fn relay_peer_client_port_for_state(
    primary: SharedRelayClientState,
) -> Arc<dyn crate::transport::relay_ports::RelayPeerClientPort> {
    Arc::new(ConnectedRelays {
        primary,
        slice_private: Arc::default(),
    })
}

impl ConnectedRelays {
    async fn resolve_route_state(
        &self,
        route: crate::transport::relay_ports::PeerRelayRoute,
        config: &crate::config::DaemonConfig,
        target: &chariox_relay::protocol::ClientTarget,
    ) -> Result<Option<SharedRelayClientState>, DaemonError> {
        use crate::transport::relay_ports::PeerRelayRoute;
        match route {
            PeerRelayRoute::PrimaryOnly => Ok(Some(Arc::clone(&self.primary))),
            PeerRelayRoute::ConnectedForConfigOnly => self
                .state_for_config(config)
                .await
                .map(Some)
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "send relay peer request",
                    message: "relay is not connected for target configuration".to_string(),
                }),
            PeerRelayRoute::ConnectedForConfigOrTemporary => {
                Ok(self.state_for_config(config).await)
            }
            PeerRelayRoute::ConnectedForPeerOrTemporary => {
                Ok(self.state_for_peer(config, target).await)
            }
            PeerRelayRoute::TemporaryOnly => Ok(None),
        }
    }

    async fn slice_private_relay_home_is_visible(
        relay_config: &crate::config::DaemonConfig,
        home_kernel_id: &str,
        relay_url: &str,
        state: &SharedRelayClientState,
    ) -> bool {
        if state.read().await.connected_relay_url().as_deref() != Some(relay_url) {
            return false;
        }
        crate::transport::relay_discovery::get_live_kernel(relay_config, home_kernel_id)
            .await
            .is_ok()
    }
}

impl crate::transport::relay_ports::RelayPeerClientPort for ConnectedRelays {
    fn is_connected(&self) -> crate::transport::relay_ports::RelayFuture<'_, bool> {
        Box::pin(async move { self.primary.read().await.connected() })
    }

    fn is_connected_for_config<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
    ) -> crate::transport::relay_ports::RelayFuture<'a, bool> {
        Box::pin(async move {
            match self.state_for_config(config).await {
                Some(state) => state.read().await.connected(),
                None => false,
            }
        })
    }

    fn metadata_port(&self) -> Arc<dyn crate::transport::relay_ports::RelayMetadataPort> {
        Arc::new(super::MainConnection::new(Arc::clone(&self.primary)))
    }

    fn send_peer_request<'a>(
        &'a self,
        route: crate::transport::relay_ports::PeerRelayRoute,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: crate::transport::relay_ports::PeerRequestTimeout,
        authorize: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(async move {
            let timeout = timeout.into_optional(config);
            let auth = || authorize.map_or(Ok(()), |f| f());
            match self.resolve_route_state(route, config, &target).await? {
                Some(state) => {
                    enqueue_peer_request_via_connected_relay_authorized(
                        config, &state, target, request, timeout, auth,
                    )
                    .await?
                    .await_response()
                    .await
                }
                None => {
                    super::peer_client::send_peer_request_via_temporary_connection_with_optional_timeout_authorized(
                        config, target, request, timeout, auth,
                    )
                    .await
                }
            }
        })
    }

    fn send_peer_request_authenticated<'a>(
        &'a self,
        route: crate::transport::relay_ports::PeerRelayRoute,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<
            (
                crate::transport::relay_peer::RelayPeerResponse,
                crate::runtime::relay_peer_authority::RelayPeerAuthority,
            ),
            DaemonError,
        >,
    > {
        Box::pin(async move {
            match self.resolve_route_state(route, config, &target).await? {
                Some(state) => {
                    super::send_peer_request_via_connected_relay_authenticated(
                        config, &state, target, request, timeout,
                    )
                    .await
                }
                None => {
                    super::send_peer_request_via_temporary_connection_authenticated(
                        config, target, request, timeout,
                    )
                    .await
                }
            }
        })
    }

    fn send_peer_request_to_known_kernel<'a>(
        &'a self,
        route: crate::transport::relay_ports::PeerRelayRoute,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        target_public_key: &'a str,
        request: RelayPeerRequest,
        timeout: crate::transport::relay_ports::PeerRequestTimeout,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(async move {
            let state = self
                .resolve_route_state(route, config, &target)
                .await?
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "send peer request to known kernel",
                    message: "relay is not connected for known-kernel request".to_string(),
                })?;
            super::send_peer_request_to_known_kernel_via_relay_with_timeout(
                config,
                &state,
                target,
                target_public_key,
                request,
                timeout.into_optional(config),
            )
            .await
        })
    }

    fn enqueue_peer_request<'a>(
        &'a self,
        route: crate::transport::relay_ports::PeerRelayRoute,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: crate::transport::relay_ports::PeerRequestTimeout,
        authorize: Option<&'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync)>,
    ) -> crate::transport::relay_ports::RelayFuture<'a, Result<RelayPeerResponseWaiter, DaemonError>>
    {
        Box::pin(async move {
            let timeout = timeout.into_optional(config);
            let auth = || authorize.map_or(Ok(()), |f| f());
            match self.resolve_route_state(route, config, &target).await? {
                Some(state) => {
                    enqueue_peer_request_via_connected_relay_authorized(
                        config, &state, target, request, timeout, auth,
                    )
                    .await
                }
                None => {
                    let response = super::peer_client::send_peer_request_via_temporary_connection_with_optional_timeout_authorized(
                        config, target, request, timeout, auth,
                    )
                    .await?;
                    Ok(RelayPeerResponseWaiter::ready(response))
                }
            }
        })
    }

    fn enqueue_connected_for_peer<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<Option<RelayPeerResponseWaiter>, DaemonError>,
    > {
        Box::pin(async move {
            match self.state_for_peer(config, &target).await {
                Some(state) => super::enqueue_peer_request_via_connected_relay_with_timeout(
                    config, &state, target, request, timeout,
                )
                .await
                .map(Some),
                None => Ok(None),
            }
        })
    }

    fn refresh_remote_inventory_projection<'a>(
        &'a self,
        config_projection: crate::runtime::projection::DaemonConfigProjectionStore,
        projection: crate::runtime::projection::RemoteRelayInventoryProjectionStore,
    ) -> crate::transport::relay_ports::RelayFuture<'a, Result<(), DaemonError>> {
        Box::pin(super::refresh_remote_inventory_projection(
            config_projection,
            projection,
            Some(Arc::clone(&self.primary)),
        ))
    }

    fn register_publication_display_tunnel<'a>(
        &'a self,
        config_projection: &'a crate::runtime::projection::DaemonConfigProjectionStore,
        target: super::RelayDisplayTunnelTarget,
        now_ms: u64,
    ) -> crate::transport::relay_ports::RelayFuture<'a, Option<String>> {
        Box::pin(async move {
            let tunnel_id = target.tunnel_id.clone();
            let registration = target.registration();
            let (outgoing_tx, relay_url) = {
                let mut guard = self.primary.write().await;
                guard.prune_expired_display_tunnels(now_ms);
                let relay_url = guard
                    .connected_relay_url()
                    .or_else(|| config_projection.snapshot().relay_url)?;
                let valid_scheme = url::Url::parse(&relay_url)
                    .ok()
                    .is_some_and(|url| matches!(url.scheme(), "ws" | "wss"));
                if !valid_scheme {
                    return None;
                }
                let outgoing_tx = guard.outgoing_sender()?;
                guard.upsert_display_tunnel(target);
                (outgoing_tx, relay_url)
            };
            if outgoing_tx
                .try_send(
                    chariox_relay::protocol::RelayEnvelope::DaemonDisplayTunnelRegister {
                        registration,
                    },
                )
                .is_err()
            {
                self.primary.write().await.remove_display_tunnel(&tunnel_id);
                return None;
            }
            Some(relay_url)
        })
    }

    fn ensure_slice_private_relay_home_connection<'a>(
        &'a self,
        app: Arc<tokio::sync::Mutex<crate::app::DaemonApp>>,
        config_projection: &'a crate::runtime::projection::DaemonConfigProjectionStore,
        slice_id: &'a str,
        relay_url: String,
        relay_token: String,
    ) -> crate::transport::relay_ports::RelayFuture<'a, Result<(), DaemonError>> {
        Box::pin(async move {
            let mut relay_config = config_projection.snapshot();
            relay_config.apply_remote_relay_override(relay_url.clone(), relay_token.clone());
            let home_kernel_id = relay_config.daemon_id.clone();
            let state = {
                let mut connectors = self.slice_private.lock().await;
                if let Some(existing) = connectors.get(slice_id) {
                    if existing.relay_url == relay_url
                        && Self::slice_private_relay_home_is_visible(
                            &relay_config,
                            &home_kernel_id,
                            &relay_url,
                            &existing.state,
                        )
                        .await
                    {
                        return Ok(());
                    }
                    let existing = connectors.remove(slice_id).expect("connector existed");
                    let _ = existing.shutdown_tx.send(true);
                }

                let state = Arc::new(RwLock::new(RelayClientState::default()));
                let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
                let task_state = Arc::clone(&state);
                let task_slice_id = slice_id.to_string();
                let task_relay_url = relay_url.clone();
                let task_relay_token = relay_token;
                // This thread polls the complete encrypted relay request chain on a
                // current-thread runtime. The platform default stack is too small for
                // that chain in debug builds, so match the normal kernel runtime.
                let task = std::thread::Builder::new()
                    .name("chariox-slice-private-relay-home".to_string())
                    .stack_size(if cfg!(debug_assertions) {
                        crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE * 2
                    } else {
                        crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE
                    })
                    .spawn(move || {
                        crate::logging::info_with_fields(
                            "daemon.slice_private_relay",
                            "home connector thread starting",
                            serde_json::json!({
                                "slice_id": task_slice_id.clone(),
                                "relay_url": task_relay_url.clone(),
                            }),
                        );
                        let runtime = match tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        {
                            Ok(runtime) => runtime,
                            Err(error) => {
                                crate::logging::warn_with_fields(
                                    "slice.private_relay",
                                    "failed to start private relay runtime",
                                    serde_json::json!({
                                        "error": error.to_string(),
                                    }),
                                );
                                return;
                            }
                        };
                        runtime.block_on(super::run_daemon_relay_connector_with_static_relay(
                            app,
                            task_state,
                            shutdown_rx,
                            task_relay_url.clone(),
                            task_relay_token,
                        ));
                        crate::logging::info_with_fields(
                            "daemon.slice_private_relay",
                            "home connector thread exited",
                            serde_json::json!({
                                "slice_id": task_slice_id,
                                "relay_url": task_relay_url.clone(),
                            }),
                        );
                    })
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "start slice private relay home connector",
                        message: error.to_string(),
                    })?;
                connectors.insert(
                    slice_id.to_string(),
                    SlicePrivateRelayConnector {
                        relay_url: relay_url.clone(),
                        state: Arc::clone(&state),
                        shutdown_tx,
                        task,
                    },
                );
                state
            };

            for _ in 0..150 {
                if Self::slice_private_relay_home_is_visible(
                    &relay_config,
                    &home_kernel_id,
                    &relay_url,
                    &state,
                )
                .await
                {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let (state_connected, connector_task_finished) = {
                let state_connected = state.read().await.connected();
                let connectors = self.slice_private.lock().await;
                let connector_task_finished = connectors
                    .get(slice_id)
                    .map(|connector| connector.task.is_finished())
                    .unwrap_or(true);
                (state_connected, connector_task_finished)
            };
            Err(DaemonError::LocalTransport {
                operation: "slice.private_relay.home_connect",
                message: format!(
                    "home kernel did not attach to private relay `{relay_url}` (state_connected={state_connected}, connector_task_finished={connector_task_finished})"
                ),
            })
        })
    }

    fn stop_slice_private_relay_home_connection<'a>(
        &'a self,
        slice_id: &'a str,
    ) -> crate::transport::relay_ports::RelayFuture<'a, ()> {
        Box::pin(async move {
            let connector = {
                let mut connectors = self.slice_private.lock().await;
                connectors.remove(slice_id)
            };
            let Some(connector) = connector else {
                return;
            };
            let _ = connector.shutdown_tx.send(true);
            drop(connector.task);
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl crate::transport::relay_ports::RelayPeerPort for ConnectedRelays {
    fn is_connected(&self) -> crate::transport::relay_ports::RelayFuture<'_, bool> {
        Box::pin(async move { self.primary.read().await.connected() })
    }

    fn send_to_known_kernel<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        target_public_key: &'a str,
        request: RelayPeerRequest,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(super::send_peer_request_to_known_kernel_via_relay(
            config,
            &self.primary,
            target,
            target_public_key,
            request,
        ))
    }

    fn discover_paired_worker<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        kernel_ref: &'a str,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<Option<chariox_relay::protocol::RelayKernelPresence>, DaemonError>,
    > {
        Box::pin(super::discover_paired_worker(
            config,
            &self.primary,
            kernel_ref,
        ))
    }

    fn send_via_connected_relay_authorized<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(super::send_peer_request_via_connected_relay_authorized(
            config,
            &self.primary,
            target,
            request,
            timeout,
            authorize,
        ))
    }

    fn send_via_temporary_connection_authorized<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(send_peer_request_via_temporary_connection_authorized(
            config, target, request, timeout, authorize,
        ))
    }

    fn send_via_temporary_connection<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(super::send_peer_request_via_temporary_connection(
            config, target, request,
        ))
    }

    fn send_leased_worker_request_authorized<'a>(
        &'a self,
        config: &'a crate::config::DaemonConfig,
        target: chariox_relay::protocol::ClientTarget,
        request: RelayPeerRequest,
        timeout: Duration,
        authorize: &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
    > {
        Box::pin(async move {
            self.enqueue_leased_worker_request_authorized(
                config, target, request, timeout, authorize,
            )
            .await?
            .await_response()
            .await
        })
    }

    fn direct_worker<'a>(
        &'a self,
        kernel_ref: &'a str,
    ) -> crate::transport::relay_ports::RelayFuture<
        'a,
        Option<chariox_relay::protocol::RelayKernelPresence>,
    > {
        Box::pin(async move { self.primary.read().await.direct_worker(kernel_ref) })
    }

    fn claim_connected_peer_public_key<'a>(
        &'a self,
        relay_url: &'a str,
        kernel_id: &'a str,
        public_key: &'a str,
    ) -> crate::transport::relay_ports::RelayFuture<'a, bool> {
        Box::pin(async move {
            let mut state = self.primary.write().await;
            if state.connected() && state.connected_relay_url().as_deref() == Some(relay_url) {
                state.claim_peer_public_key(kernel_id, public_key)
            } else {
                true
            }
        })
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A worker on the other end of a home's connected relay connection: the
/// home holds its peer key, and requests leave over the encrypted wire.
#[cfg(test)]
pub(crate) struct ConnectedWorkerRig {
    worker: crate::config::DaemonConfig,
    home_public_key: String,
    state: SharedRelayClientState,
    wire: tokio::sync::mpsc::Receiver<chariox_relay::protocol::RelayEnvelope>,
    /// Requests above the priority lane's size (file slices) travel on the bulk lane.
    bulk: tokio::sync::mpsc::Receiver<chariox_relay::protocol::RelayEnvelope>,
}

#[cfg(test)]
impl ConnectedWorkerRig {
    pub(crate) async fn connect(
        state: &SharedRelayClientState,
        home: &crate::config::DaemonConfig,
        relay_url: &str,
    ) -> Self {
        let worker = crate::config::DaemonConfig::for_tests();
        let (sender, wire, bulk) = super::RelayOutgoingSender::channel(4);
        {
            let mut relay = state.write().await;
            relay.test_set_connected_sender(sender, relay_url);
            relay.remember_peer_public_key(&worker.daemon_id, worker.relay_public_key.clone());
        }
        Self {
            home_public_key: home.relay_public_key.clone(),
            state: Arc::clone(state),
            worker,
            wire,
            bulk,
        }
    }

    pub(crate) fn worker_kernel_id(&self) -> &str {
        &self.worker.daemon_id
    }

    /// Receive the next request over the connected wire, decrypt it as the
    /// worker, and answer it with `respond`. Panics when no request arrives.
    pub(crate) async fn answer(
        &mut self,
        respond: impl FnOnce(&RelayPeerRequest) -> crate::transport::relay_peer::RelayPeerResponse,
    ) -> RelayPeerRequest {
        let (request_id, request) = self.next_request().await;
        self.reply(request_id, Ok(respond(&request))).await;
        request
    }

    /// Answer the next request with what a worker's handler returns: a refusal travels back as
    /// the relay error the worker's request loop maps it to.
    pub(crate) async fn serve<F>(&mut self, handle: impl FnOnce(RelayPeerRequest) -> F)
    where
        F: std::future::Future<
            Output = Result<crate::transport::relay_peer::RelayPeerResponse, DaemonError>,
        >,
    {
        let (request_id, request) = self.next_request().await;
        let answer = handle(request)
            .await
            .map_err(|error| super::request_errors::map_relay_error(&error));
        self.reply(request_id, answer).await;
    }

    /// Runs `call` while answering each request it sends with `respond`; `None` leaves a request
    /// unanswered, as a worker that never replies does.
    pub(crate) async fn answer_while<T>(
        &mut self,
        call: impl std::future::Future<Output = T>,
        mut respond: impl FnMut(
            &RelayPeerRequest,
        ) -> Option<crate::transport::relay_peer::RelayPeerResponse>,
    ) -> T {
        tokio::pin!(call);
        loop {
            tokio::select! {
                output = &mut call => return output,
                (request_id, request) = self.receive() => {
                    if let Some(response) = respond(&request) {
                        self.reply(request_id, Ok(response)).await;
                    }
                }
            }
        }
    }

    async fn next_request(&mut self) -> (String, RelayPeerRequest) {
        tokio::time::timeout(Duration::from_secs(5), self.receive())
            .await
            .expect("the request must use the connected encrypted peer transport")
    }

    /// The next request the home sends, as the worker decrypts it.
    pub(crate) async fn receive(&mut self) -> (String, RelayPeerRequest) {
        use crate::transport::relay_crypto;
        let envelope = tokio::select! {
            envelope = self.wire.recv() => envelope,
            envelope = self.bulk.recv() => envelope,
        }
        .expect("the connected wire stays open");
        let chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest {
            request_id,
            target,
            encrypted_request,
        } = envelope
        else {
            panic!("expected a peer request")
        };
        assert_eq!(
            target.daemon_id.as_deref(),
            Some(self.worker.daemon_id.as_str())
        );
        let decoded = relay_crypto::decrypt_payload_for_private_key(
            &self.worker.relay_private_key,
            &encrypted_request,
        )
        .unwrap();
        (
            request_id,
            serde_json::from_slice(
                &crate::transport::framed_plaintext::open(&decoded.plaintext)
                    .unwrap()
                    .0,
            )
            .unwrap(),
        )
    }

    pub(crate) async fn reply(
        &self,
        request_id: String,
        answer: Result<
            crate::transport::relay_peer::RelayPeerResponse,
            chariox_relay::protocol::RelayError,
        >,
    ) {
        match answer {
            Ok(response) => {
                let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
                    &self.worker.relay_private_key,
                    &self.home_public_key,
                    &serde_json::to_vec(&response).unwrap(),
                )
                .unwrap();
                super::resolve_pending_peer_response_for_test(
                    &self.state,
                    request_id,
                    self.worker.daemon_id.clone(),
                    encrypted,
                )
                .await;
            }
            Err(error) => {
                super::resolve_pending_peer_error_for_test(
                    &self.state,
                    request_id,
                    self.worker.daemon_id.clone(),
                    error,
                )
                .await;
            }
        }
    }
}
