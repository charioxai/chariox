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
