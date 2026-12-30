// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Relay connection state transitions and Cloud presence publication.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot, watch, RwLock};
use tokio::time::timeout;

use crate::local::RelayRegistrationRefusal;
use crate::runtime::cloud_api_client::CLOUD_PRESENCE_REQUEST_TIMEOUT;
use crate::runtime::router::CommandRouter;
#[cfg(test)]
use crate::transport::relay_peer::RelayPeerRequest;

#[cfg(test)]
use chariox_relay::protocol::RelayDisplayTunnelRegistration;
use chariox_relay::protocol::{RelayDisplayTunnelStreamChunk, RelayEnvelope, RelayError};

use super::peer_client::RelayPeerResponseEnvelope;
use super::request_errors::relay_error;
use super::RelayOutgoingSender;

/// The request carries its own budget; this bound only catches a publish that
/// stalls before the request starts, so it must outlast the request.
const CLOUD_RELAY_PRESENCE_PUBLISH_TIMEOUT: Duration =
    CLOUD_PRESENCE_REQUEST_TIMEOUT.saturating_add(Duration::from_secs(1));
const MANAGED_SLICE_ACTIVATION_EXPECTATION_TTL: Duration = Duration::from_secs(30);
const MANAGED_SLICE_ACTIVATION_CONFIRMATION_TTL: Duration = Duration::from_secs(30);
const MANAGED_SLICE_ACTIVATION_CONFIRMATION_MAX_ATTEMPTS: u8 = 3;

#[derive(Debug, Default, Clone)]
pub(super) struct ManagedSliceActivationSignal {
    pending: Arc<AtomicBool>,
    staged: Arc<tokio::sync::Notify>,
}

impl ManagedSliceActivationSignal {
    pub(super) fn has_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    pub(super) fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.staged.notified()
    }

    fn mark_pending(&self) {
        self.pending.store(true, Ordering::Release);
        self.staged.notify_one();
    }

    fn clear_pending(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

#[derive(Debug)]
pub(super) struct PeerReply {
    pub(super) direct: bool,
    pub(super) sender: oneshot::Sender<RelayPeerResponseEnvelope>,
}

#[allow(dead_code)]
#[derive(Debug, Default)]
pub struct RelayClientState {
    pub(super) connected: bool,
    connected_since: Option<tokio::time::Instant>,
    acknowledged_connections: u64,
    /// Wakes whoever publishes `connected` elsewhere as soon as it changes.
    connection_changes: watch::Sender<bool>,
    registration_refused: Option<(String, RelayRegistrationRefusal)>,
    reply_queue_closed_relay_url: Option<String>,
    pub(super) connected_relay_url: Option<String>,
    pub(super) ice_servers: Vec<chariox_relay::protocol::RelayIceServer>,
    pub(super) outgoing_tx: Option<RelayOutgoingSender>,
    pub(super) speech: Option<super::peer_events::SpeechLink>,
    pub(super) peer_direct: Arc<super::peer_direct::PeerDirectManager>,
    pub(super) router_weak: Option<std::sync::Weak<CommandRouter>>,
    pub(super) pending_peer_requests: BTreeMap<String, PeerReply>,
    /// Kernel-list questions sent over this connection, by request id.
    pub(super) pending_metadata_requests: BTreeMap<String, oneshot::Sender<RelayEnvelope>>,
    pub(super) next_peer_request_id: u64,
    pinned_peer_public_keys: BTreeMap<String, String>,
    peer_public_keys: BTreeMap<String, String>,
    peer_protocol_versions: BTreeMap<String, u32>,
    pub(super) display_tunnels: BTreeMap<String, RelayDisplayTunnelTarget>,
    pub(super) pending_display_tunnel_registrations:
        BTreeMap<String, oneshot::Sender<Option<RelayError>>>,
    pub(super) display_streams: BTreeMap<String, mpsc::Sender<RelayDisplayTunnelClientEvent>>,
    #[cfg(test)]
    lose_next_peer_response_payload: Option<TestPeerResponseLoss>,
    #[cfg(test)]
    test_authenticated_peer_request_observer:
        Option<mpsc::UnboundedSender<TestPeerRequestObservation>>,
    managed_slice_activation_expectations: BTreeMap<String, ManagedSliceRelayActivationExpectation>,
    pending_managed_slice_activation_confirmation:
        Option<PendingManagedSliceActivationConfirmation>,
    managed_slice_activation_signal: ManagedSliceActivationSignal,
}

#[cfg(test)]
#[derive(Debug)]
struct TestPeerResponseLoss {
    forget_action_receipts: bool,
    target: TestPeerResponseKind,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TestPeerResponseKind {
    Other,
    BrowserMutation,
    LeasedPrompt,
    LeasedSteer,
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) enum TestPeerRequestObservation {
    InstallProviderAccountCopy {
        operation_id: String,
        release: oneshot::Sender<()>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManagedSliceRelayActivationExpectation {
    worker_kernel_id: String,
    worker_relay_subject: String,
    worker_public_key: String,
    activation_nonce: String,
    confirmed: bool,
    expires_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingManagedSliceActivationConfirmation {
    pub(crate) slice_id: String,
    pub(crate) owner_kernel_id: String,
    pub(crate) owner_public_key: String,
    pub(crate) worker_kernel_id: String,
    pub(crate) activation_nonce: String,
    expires_at: Instant,
    pub(super) attempts: u8,
}

impl PendingManagedSliceActivationConfirmation {
    pub(crate) fn new(
        slice_id: String,
        owner_kernel_id: String,
        owner_public_key: String,
        worker_kernel_id: String,
        activation_nonce: String,
    ) -> Self {
        Self {
            slice_id,
            owner_kernel_id,
            owner_public_key,
            worker_kernel_id,
            activation_nonce,
            expires_at: Instant::now() + MANAGED_SLICE_ACTIVATION_CONFIRMATION_TTL,
            attempts: 0,
        }
    }
}

impl RelayClientState {
    pub(crate) fn with_pinned_peer_public_keys(
        pinned_peer_public_keys: BTreeMap<String, String>,
    ) -> Self {
        Self {
            pinned_peer_public_keys,
            ..Self::default()
        }
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub(crate) fn registration_refusal(
        &self,
        relay_url: Option<&str>,
    ) -> Option<RelayRegistrationRefusal> {
        self.registration_refused
            .as_ref()
            .and_then(|(url, refusal)| (Some(url.as_str()) == relay_url).then(|| refusal.clone()))
    }

    pub(super) fn set_registration_refusal(
        &mut self,
        relay_url: &str,
        refusal: RelayRegistrationRefusal,
    ) {
        self.registration_refused = Some((relay_url.into(), refusal));
    }

    pub(super) fn clear_registration_refusal(&mut self) {
        self.registration_refused = None;
    }

    pub(crate) fn connection_changes(&self) -> watch::Receiver<bool> {
        self.connection_changes.subscribe()
    }

    pub(super) fn record_reply_queue_closed(&mut self, relay_url: &str) {
        self.reply_queue_closed_relay_url = Some(relay_url.into());
    }

    pub(crate) fn reply_queue_closed(&self, relay_url: Option<&str>) -> bool {
        self.reply_queue_closed_relay_url
            .as_deref()
            .is_some_and(|closed_url| relay_url == Some(closed_url))
    }

    fn set_connection(&mut self, connected: bool) {
        if connected && !self.connected {
            self.acknowledged_connections = self.acknowledged_connections.saturating_add(1);
            self.connected_since = Some(tokio::time::Instant::now());
        } else if !connected {
            self.connected_since = None;
        }
        self.connected = connected;
        // Row 2074: told only when it changes. Whoever follows it writes files at each one.
        self.connection_changes
            .send_if_modified(|told| std::mem::replace(told, connected) != connected);
    }

    pub(crate) fn startup_probe_connection(&self) -> (u64, Option<tokio::time::Instant>) {
        (self.acknowledged_connections, self.connected_since)
    }

    pub(crate) fn outgoing_sender(&self) -> Option<RelayOutgoingSender> {
        self.outgoing_tx.clone()
    }

    pub(crate) fn connected_relay_url(&self) -> Option<String> {
        self.connected_relay_url.clone()
    }

    pub(crate) fn direct_worker(
        &self,
        id: &str,
    ) -> Option<chariox_relay::protocol::RelayKernelPresence> {
        self.peer_direct.paired_worker(id)
    }

    pub(crate) fn peer_public_key(&self, target_ref: &str) -> Option<String> {
        self.pinned_peer_public_keys
            .get(target_ref)
            .or_else(|| self.peer_public_keys.get(target_ref))
            .cloned()
    }

    pub(crate) fn pinned_peer_public_key(&self, target_ref: &str) -> Option<String> {
        self.pinned_peer_public_keys.get(target_ref).cloned()
    }

    pub(crate) fn pin_peer_public_key(
        &mut self,
        target_ref: impl Into<String>,
        public_key: impl Into<String>,
    ) {
        self.pinned_peer_public_keys
            .insert(target_ref.into(), public_key.into());
    }

    pub(crate) fn remember_peer_public_key(
        &mut self,
        target_ref: impl Into<String>,
        public_key: impl Into<String>,
    ) {
        self.peer_public_keys
            .insert(target_ref.into(), public_key.into());
    }

    pub(crate) fn peer_protocol_version(&self, kernel_id: &str) -> Option<u32> {
        self.peer_protocol_versions.get(kernel_id).copied()
    }

    pub(crate) fn record_peer_protocol_version(
        &mut self,
        kernel_id: impl Into<String>,
        version: u32,
    ) {
        self.peer_protocol_versions
            .insert(kernel_id.into(), version);
    }

    pub(crate) fn claim_peer_public_key(&mut self, target_ref: &str, public_key: &str) -> bool {
        match self.peer_public_key(target_ref) {
            Some(existing) if existing == public_key => {
                self.pin_peer_public_key(target_ref, public_key);
                true
            }
            Some(_) => false,
            None => {
                self.pin_peer_public_key(target_ref, public_key);
                true
            }
        }
    }

    pub(crate) fn begin_managed_slice_relay_activation(
        &mut self,
        slice_id: String,
        worker_kernel_id: String,
        worker_relay_subject: String,
        worker_public_key: String,
        activation_nonce: String,
    ) {
        self.prune_managed_slice_relay_activations(Instant::now());
        self.managed_slice_activation_expectations.insert(
            slice_id,
            ManagedSliceRelayActivationExpectation {
                worker_kernel_id,
                worker_relay_subject,
                worker_public_key,
                activation_nonce,
                confirmed: false,
                expires_at: Instant::now() + MANAGED_SLICE_ACTIVATION_EXPECTATION_TTL,
            },
        );
    }

    pub(crate) fn confirm_managed_slice_relay_activation(
        &mut self,
        slice_id: &str,
        worker_kernel_id: &str,
        worker_relay_subject: &str,
        worker_public_key: &str,
        activation_nonce: &str,
    ) -> bool {
        self.prune_managed_slice_relay_activations(Instant::now());
        let Some(expectation) = self.managed_slice_activation_expectations.get_mut(slice_id) else {
            return false;
        };
        if expectation.worker_kernel_id != worker_kernel_id
            || expectation.worker_relay_subject != worker_relay_subject
            || expectation.worker_public_key != worker_public_key
            || expectation.activation_nonce != activation_nonce
        {
            return false;
        }
        expectation.confirmed = true;
        true
    }

    pub(crate) fn managed_slice_relay_activation_confirmed(
        &self,
        slice_id: &str,
        activation_nonce: &str,
    ) -> bool {
        self.managed_slice_activation_expectations
            .get(slice_id)
            .is_some_and(|expectation| {
                expectation.activation_nonce == activation_nonce
                    && expectation.confirmed
                    && expectation.expires_at > Instant::now()
            })
    }

    pub(crate) fn retain_completed_managed_slice_relay_activation(
        &mut self,
        slice_id: &str,
        activation_nonce: &str,
    ) {
        if let Some(expectation) = self.managed_slice_activation_expectations.get_mut(slice_id) {
            if expectation.activation_nonce == activation_nonce && expectation.confirmed {
                expectation.expires_at = Instant::now() + MANAGED_SLICE_ACTIVATION_EXPECTATION_TTL;
            }
        }
    }

    pub(crate) fn discard_managed_slice_relay_activation(
        &mut self,
        slice_id: &str,
        activation_nonce: &str,
    ) {
        if self
            .managed_slice_activation_expectations
            .get(slice_id)
            .is_some_and(|expectation| expectation.activation_nonce == activation_nonce)
        {
            self.managed_slice_activation_expectations.remove(slice_id);
        }
    }

    pub(crate) fn stage_managed_slice_activation_confirmation(
        &mut self,
        confirmation: PendingManagedSliceActivationConfirmation,
    ) {
        self.pending_managed_slice_activation_confirmation = Some(confirmation);
        self.managed_slice_activation_signal.mark_pending();
    }

    pub(super) fn managed_slice_activation_signal(&self) -> ManagedSliceActivationSignal {
        self.managed_slice_activation_signal.clone()
    }

    pub(crate) fn claim_pending_managed_slice_activation_confirmation(
        &mut self,
    ) -> Option<PendingManagedSliceActivationConfirmation> {
        let expired_or_exhausted = self
            .pending_managed_slice_activation_confirmation
            .as_ref()
            .is_some_and(|pending| {
                pending.expires_at <= Instant::now()
                    || pending.attempts >= MANAGED_SLICE_ACTIVATION_CONFIRMATION_MAX_ATTEMPTS
            });
        if expired_or_exhausted {
            self.pending_managed_slice_activation_confirmation = None;
            self.managed_slice_activation_signal.clear_pending();
            return None;
        }
        let Some(pending) = self.pending_managed_slice_activation_confirmation.as_mut() else {
            self.managed_slice_activation_signal.clear_pending();
            return None;
        };
        pending.attempts += 1;
        Some(pending.clone())
    }

    #[cfg(test)]
    pub(crate) fn pending_managed_slice_activation_confirmation(
        &self,
    ) -> Option<PendingManagedSliceActivationConfirmation> {
        self.pending_managed_slice_activation_confirmation
            .as_ref()
            .filter(|pending| {
                pending.expires_at > Instant::now()
                    && pending.attempts < MANAGED_SLICE_ACTIVATION_CONFIRMATION_MAX_ATTEMPTS
            })
            .cloned()
    }

    pub(crate) fn finish_managed_slice_activation_confirmation(
        &mut self,
        slice_id: &str,
        activation_nonce: &str,
    ) {
        if self
            .pending_managed_slice_activation_confirmation
            .as_ref()
            .is_some_and(|pending| {
                pending.slice_id == slice_id && pending.activation_nonce == activation_nonce
            })
        {
            self.pending_managed_slice_activation_confirmation = None;
            self.managed_slice_activation_signal.clear_pending();
        }
    }

    fn prune_managed_slice_relay_activations(&mut self, now: Instant) {
        self.managed_slice_activation_expectations
            .retain(|_, expectation| expectation.expires_at > now);
    }

    pub(super) fn forget_peer_public_key(&mut self, target_ref: &str) {
        self.peer_public_keys.remove(target_ref);
    }

    pub(crate) fn upsert_display_tunnel(&mut self, target: RelayDisplayTunnelTarget) {
        self.display_tunnels
            .insert(target.tunnel_id.clone(), target);
    }

    pub(crate) fn remove_display_tunnel(&mut self, tunnel_id: &str) {
        self.display_tunnels.remove(tunnel_id);
    }

    pub(crate) fn insert_pending_display_tunnel_registration(
        &mut self,
        tunnel_id: String,
        sender: oneshot::Sender<Option<RelayError>>,
    ) {
        self.pending_display_tunnel_registrations
            .insert(tunnel_id, sender);
    }

    pub(crate) fn resolve_display_tunnel_registration(
        &mut self,
        tunnel_id: &str,
        error: Option<RelayError>,
    ) {
        if let Some(sender) = self.pending_display_tunnel_registrations.remove(tunnel_id) {
            let _ = sender.send(error);
        }
    }

    pub(crate) fn cancel_display_tunnel_registration(&mut self, tunnel_id: &str) {
        self.pending_display_tunnel_registrations.remove(tunnel_id);
    }

    pub(crate) fn remove_display_tunnels_for_slice(&mut self, slice_id: &str) -> Vec<String> {
        let mut removed = Vec::new();
        self.display_tunnels.retain(|tunnel_id, target| {
            if target.slice_id == slice_id {
                removed.push(tunnel_id.clone());
                false
            } else {
                true
            }
        });
        removed
    }

    pub(crate) fn display_tunnel(
        &self,
        tunnel_id: &str,
        now_ms: u64,
    ) -> Option<RelayDisplayTunnelTarget> {
        self.display_tunnels
            .get(tunnel_id)
            .filter(|target| target.expires_at_ms > now_ms)
            .cloned()
    }

    pub(crate) fn claim_display_tunnel_for_open(
        &mut self,
        tunnel_id: &str,
        now_ms: u64,
    ) -> Option<RelayDisplayTunnelTarget> {
        let target = self
            .display_tunnels
            .get(tunnel_id)
            .filter(|target| target.expires_at_ms > now_ms)?;
        if matches!(&target.kind, RelayDisplayTunnelTargetKind::Selkies { .. }) {
            self.display_tunnels.remove(tunnel_id)
        } else {
            Some(target.clone())
        }
    }

    pub(crate) fn display_tunnel_for_slice(
        &self,
        slice_id: &str,
        local_base_url: &str,
    ) -> Option<RelayDisplayTunnelTarget> {
        self.display_tunnels
            .values()
            .find(|target| {
                target.slice_id == slice_id && target.kind.local_base_url() == Some(local_base_url)
            })
            .cloned()
    }

    pub(crate) fn display_tunnel_registration_pending(&self, tunnel_id: &str) -> bool {
        self.pending_display_tunnel_registrations
            .contains_key(tunnel_id)
    }

    pub(crate) fn prune_expired_display_tunnels(&mut self, now_ms: u64) {
        self.display_tunnels
            .retain(|_, target| target.expires_at_ms > now_ms);
    }

    pub(crate) fn insert_display_stream(
        &mut self,
        stream_id: String,
        sender: mpsc::Sender<RelayDisplayTunnelClientEvent>,
    ) {
        self.display_streams.insert(stream_id, sender);
    }

    pub(crate) fn remove_display_stream(&mut self, stream_id: &str) {
        self.display_streams.remove(stream_id);
    }

    #[cfg(test)]
    pub(crate) fn display_stream_sender(
        &self,
        stream_id: &str,
    ) -> Option<mpsc::Sender<RelayDisplayTunnelClientEvent>> {
        self.display_streams.get(stream_id).cloned()
    }

    pub(crate) fn try_send_display_stream_event(
        &mut self,
        stream_id: &str,
        event: RelayDisplayTunnelClientEvent,
    ) -> bool {
        let Some(sender) = self.display_streams.get(stream_id) else {
            return false;
        };
        match sender.try_send(event) {
            Ok(()) => return true,
            Err(error) => crate::logging::warn_with_fields(
                "display.proxy",
                "display ingress stopped",
                serde_json::json!({"stream_id": stream_id, "full": matches!(error, mpsc::error::TrySendError::Full(_))}),
            ),
        }
        // Never drop an encrypted fragment and leave the channel alive: the
        // next packet would be out of sequence. Removing the only state-owned
        // sender closes the bounded ingress after already-queued work drains.
        self.display_streams.remove(stream_id);
        false
    }

    #[cfg(test)]
    pub(crate) fn test_set_connected_sender(
        &mut self,
        outgoing_tx: RelayOutgoingSender,
        relay_url: impl Into<String>,
    ) {
        self.set_connection(true);
        self.connected_relay_url = Some(relay_url.into());
        self.outgoing_tx = Some(outgoing_tx);
    }

    #[cfg(test)]
    pub(crate) fn test_mark_disconnected(&mut self) {
        self.set_connection(false);
    }

    #[cfg(test)]
    pub(crate) fn test_lose_next_leased_prompt_response(&mut self) {
        self.lose_next_peer_response_payload = Some(TestPeerResponseLoss {
            forget_action_receipts: false,
            target: TestPeerResponseKind::LeasedPrompt,
        });
    }

    #[cfg(test)]
    pub(crate) fn test_lose_next_leased_steer_response(&mut self) {
        self.lose_next_peer_response_payload = Some(TestPeerResponseLoss {
            forget_action_receipts: false,
            target: TestPeerResponseKind::LeasedSteer,
        });
    }

    #[cfg(test)]
    pub(crate) fn test_lose_next_browser_mutation_response(
        &mut self,
        forget_action_receipts: bool,
    ) {
        self.lose_next_peer_response_payload = Some(TestPeerResponseLoss {
            forget_action_receipts,
            target: TestPeerResponseKind::BrowserMutation,
        });
    }

    #[cfg(test)]
    pub(crate) fn test_set_authenticated_peer_request_observer(
        &mut self,
        observer: mpsc::UnboundedSender<TestPeerRequestObservation>,
    ) {
        self.test_authenticated_peer_request_observer = Some(observer);
    }

    #[cfg(test)]
    pub(crate) fn test_clear_authenticated_peer_request_observer(&mut self) {
        self.test_authenticated_peer_request_observer = None;
    }

    #[cfg(test)]
    pub(super) fn test_observe_authenticated_peer_request(
        &self,
        request: &RelayPeerRequest,
    ) -> Option<oneshot::Receiver<()>> {
        let observer = self.test_authenticated_peer_request_observer.as_ref()?;
        let (observation, release) = match request {
            RelayPeerRequest::InstallProviderAccountCopy { binding, .. } => {
                let (release_tx, release_rx) = oneshot::channel();
                (
                    TestPeerRequestObservation::InstallProviderAccountCopy {
                        operation_id: binding.operation_id.clone(),
                        release: release_tx,
                    },
                    Some(release_rx),
                )
            }
            _ => return None,
        };
        if observer.send(observation).is_err() {
            return None;
        }
        release
    }

    #[cfg(test)]
    pub(super) fn test_take_lost_peer_response_payload(
        &mut self,
        kind: TestPeerResponseKind,
    ) -> Option<bool> {
        let loss = self.lose_next_peer_response_payload.as_ref()?;
        if loss.target != kind {
            return None;
        }
        self.lose_next_peer_response_payload
            .take()
            .map(|loss| loss.forget_action_receipts)
    }
}

pub(crate) use chariox_kernel_base::transport::relay_ports::{
    RelayDisplayTunnelTarget, RelayDisplayTunnelTargetKind,
};

#[derive(Debug, Clone)]
pub(crate) enum RelayDisplayTunnelClientEvent {
    Chunk(RelayDisplayTunnelStreamChunk),
    Close,
}

pub(super) async fn set_connected(
    state: &Arc<RwLock<RelayClientState>>,
    outgoing_tx: RelayOutgoingSender,
    relay_url: String,
) -> Result<usize, String> {
    let registrations = {
        let mut guard = state.write().await;
        guard.registration_refused = None;
        guard.reply_queue_closed_relay_url = None;
        guard.set_connection(true);
        guard.connected_relay_url = Some(relay_url);
        guard.outgoing_tx = Some(outgoing_tx.clone());
        guard.prune_managed_slice_relay_activations(Instant::now());
        guard.prune_expired_display_tunnels(crate::session::unix_epoch_ms());
        guard
            .display_tunnels
            .values()
            .map(RelayDisplayTunnelTarget::registration)
            .collect::<Vec<_>>()
    };
    for registration in &registrations {
        outgoing_tx
            .try_send(RelayEnvelope::DaemonDisplayTunnelRegister {
                registration: registration.clone(),
            })
            .map_err(|error| {
                format!(
                    "failed to replay display tunnel {} after relay reconnect: {error}",
                    registration.tunnel_id
                )
            })?;
    }
    Ok(registrations.len())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CloudPresencePublishOutcome {
    Published,
    Failed,
    TimedOut,
}

pub(super) async fn publish_cloud_presence(
    router: &Arc<CommandRouter>,
    online: bool,
    reason: &str,
    route: Option<&crate::runtime::cloud_relay_control::DirectScreenRoute>,
    registration: Option<&chariox_relay::protocol::DaemonRegistration>,
) -> CloudPresencePublishOutcome {
    let publish_started = Instant::now();
    match timeout(
        CLOUD_RELAY_PRESENCE_PUBLISH_TIMEOUT,
        router.publish_cloud_kernel_presence(online, route, registration),
    )
    .await
    {
        Ok(Ok(())) => {
            crate::logging::info_with_fields(
                "daemon.startup",
                if online {
                    "kernel cloud presence visible"
                } else {
                    "kernel cloud presence offline"
                },
                serde_json::json!({
                    "online": online,
                    "reason": reason,
                    "publish_ms": publish_started.elapsed().as_millis(),
                }),
            );
            CloudPresencePublishOutcome::Published
        }
        Ok(Err(error)) => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "failed to publish cloud relay presence",
                serde_json::json!({
                    "online": online,
                    "reason": reason,
                    "publish_ms": publish_started.elapsed().as_millis(),
                    "error": error.to_string(),
                }),
            );
            CloudPresencePublishOutcome::Failed
        }
        Err(_) => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "cloud relay presence publish timed out",
                serde_json::json!({
                    "online": online,
                    "reason": reason,
                    "timeout_ms": CLOUD_RELAY_PRESENCE_PUBLISH_TIMEOUT.as_millis(),
                }),
            );
            CloudPresencePublishOutcome::TimedOut
        }
    }
}

pub(super) async fn publish_offline_and_set_disconnected(
    presence: &super::CloudPresencePublisher,
    state: &Arc<RwLock<RelayClientState>>,
    reason: &str,
) {
    crate::logging::warn_with_fields(
        "daemon.relay_client",
        "relay socket disconnected",
        serde_json::json!({
            "reason": reason,
        }),
    );
    let _ = set_disconnected(state).await;
    presence.publish(false, reason);
}

/// Disconnect for a transient link drop or failed connect attempt: only schedules
/// a debounced offline presence update when transitioning out of a connected state,
/// preventing offline flap storms on repeated connect timeouts.
pub(super) async fn publish_transient_offline_and_set_disconnected(
    presence: &super::CloudPresencePublisher,
    state: &Arc<RwLock<RelayClientState>>,
    reason: &str,
) {
    crate::logging::warn_with_fields(
        "daemon.relay_client",
        "relay socket disconnected",
        serde_json::json!({
            "reason": reason,
        }),
    );
    if set_disconnected(state).await {
        presence.publish_transient_offline(reason);
    }
}

pub(super) async fn set_disconnected(state: &Arc<RwLock<RelayClientState>>) -> bool {
    // Drop pooled keep-alive Cloud HTTP sockets before offline/reconnect presence publishes run
    // so an interface switch cannot stall on a half-open socket bound to the old address.
    crate::runtime::cloud_api_client::reset_cloud_json_agent();
    let (was_connected, pending_peer, pending_display_tunnels) = {
        let mut guard = state.write().await;
        let was_connected = guard.connected;
        guard.set_connection(false);
        guard.connected_relay_url = None;
        guard.speech = None;
        guard.outgoing_tx = None;
        guard.peer_public_keys.clear();
        guard.managed_slice_activation_expectations.clear();
        guard.display_streams.clear();
        // Dropping the senders ends each waiting question; its caller asks again.
        guard.pending_metadata_requests.clear();
        (
            was_connected,
            guard
                .pending_peer_requests
                .extract_if(.., |_, pending| !pending.direct)
                .collect::<Vec<_>>(),
            std::mem::take(&mut guard.pending_display_tunnel_registrations),
        )
    };
    for (_, sender) in pending_peer {
        let _ = sender.sender.send(RelayPeerResponseEnvelope {
            from_daemon_id: String::new(),
            encrypted_response: None,
            error: Some(relay_error(
                "relay_disconnected",
                "relay connection closed before peer response arrived",
                true,
            )),
        });
    }
    drop(pending_display_tunnels);
    was_connected
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disconnect_forgets_cached_peer_keys() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        state
            .write()
            .await
            .remember_peer_public_key("worker-1", "public-key-1");

        assert_eq!(
            state.read().await.peer_public_key("worker-1").as_deref(),
            Some("public-key-1")
        );

        let _ = set_disconnected(&state).await;

        assert!(state.read().await.peer_public_key("worker-1").is_none());
    }

    #[tokio::test]
    async fn set_disconnected_reports_whether_connection_was_active() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        // Repeated failed connect attempts while already disconnected must report false
        // so transient disconnects do not spam offline presence publishes.
        assert!(!set_disconnected(&state).await);
        state.write().await.set_connection(true);
        assert!(set_disconnected(&state).await);
        assert!(!set_disconnected(&state).await);
    }

    #[tokio::test]
    async fn row_2074_the_connection_is_told_only_when_it_changes() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let mut changes = state.read().await.connection_changes();
        let _ = set_disconnected(&state).await;
        assert!(
            !changes.has_changed().unwrap(),
            "it was not connected before"
        );
        state.write().await.set_connection(true);
        assert!(changes.has_changed().unwrap());
        assert!(*changes.borrow_and_update());
        state.write().await.set_connection(true);
        assert!(!changes.has_changed().unwrap());
        // A link that drops and returns before anyone looks is still told.
        let _ = set_disconnected(&state).await;
        state.write().await.set_connection(true);
        assert!(changes.has_changed().unwrap());
        assert!(*changes.borrow_and_update());
    }

    #[tokio::test]
    async fn disconnect_and_transport_failure_preserve_bound_worker_key() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        state
            .write()
            .await
            .pin_peer_public_key("worker-1", "public-key-1");

        set_disconnected(&state).await;
        state.write().await.forget_peer_public_key("worker-1");

        assert_eq!(
            state.read().await.peer_public_key("worker-1").as_deref(),
            Some("public-key-1")
        );
    }

    #[test]
    fn peer_key_claim_is_idempotent_but_rejects_rebinding() {
        let mut state = RelayClientState::default();
        assert!(state.claim_peer_public_key("worker-1", "public-key-1"));
        assert!(state.claim_peer_public_key("worker-1", "public-key-1"));
        assert!(!state.claim_peer_public_key("worker-1", "public-key-2"));
        state.forget_peer_public_key("worker-1");
        assert_eq!(
            state.peer_public_key("worker-1").as_deref(),
            Some("public-key-1")
        );
    }

    #[test]
    fn relay_state_restores_durable_peer_key_pins() {
        let state = RelayClientState::with_pinned_peer_public_keys(BTreeMap::from([(
            "worker-1".to_string(),
            "public-key-1".to_string(),
        )]));

        assert_eq!(
            state.peer_public_key("worker-1").as_deref(),
            Some("public-key-1")
        );
        assert!(state.peer_public_key("worker-2").is_none());
    }

    #[test]
    fn managed_slice_activation_requires_exact_worker_subject_key_and_nonce() {
        let mut state = RelayClientState::default();
        state.begin_managed_slice_relay_activation(
            "slice-1".to_string(),
            "worker-1".to_string(),
            "slice:dev".to_string(),
            "worker-key".to_string(),
            "activation-1".to_string(),
        );

        for (worker_id, subject, key, nonce) in [
            ("worker-2", "slice:dev", "worker-key", "activation-1"),
            ("worker-1", "slice:other", "worker-key", "activation-1"),
            ("worker-1", "slice:dev", "replacement-key", "activation-1"),
            ("worker-1", "slice:dev", "worker-key", "activation-2"),
        ] {
            assert!(
                !state.confirm_managed_slice_relay_activation(
                    "slice-1", worker_id, subject, key, nonce,
                )
            );
            assert!(!state.managed_slice_relay_activation_confirmed("slice-1", "activation-1"));
        }

        assert!(state.confirm_managed_slice_relay_activation(
            "slice-1",
            "worker-1",
            "slice:dev",
            "worker-key",
            "activation-1",
        ));
        assert!(state.managed_slice_relay_activation_confirmed("slice-1", "activation-1"));
        assert!(!state.managed_slice_relay_activation_confirmed("slice-1", "activation-2"));
    }

    #[test]
    fn cancelled_owner_activation_expires_and_cannot_be_confirmed() {
        let mut state = RelayClientState::default();
        state.begin_managed_slice_relay_activation(
            "slice-1".to_string(),
            "worker-1".to_string(),
            "slice:dev".to_string(),
            "worker-key".to_string(),
            "activation-1".to_string(),
        );
        state
            .managed_slice_activation_expectations
            .get_mut("slice-1")
            .expect("expectation should exist")
            .expires_at = Instant::now() - Duration::from_millis(1);

        assert!(!state.confirm_managed_slice_relay_activation(
            "slice-1",
            "worker-1",
            "slice:dev",
            "worker-key",
            "activation-1",
        ));
        assert!(!state
            .managed_slice_activation_expectations
            .contains_key("slice-1"));
    }

    #[test]
    fn worker_confirmation_is_bounded_by_attempts_and_expiry() {
        let pending = || {
            PendingManagedSliceActivationConfirmation::new(
                "slice-1".to_string(),
                "owner-1".to_string(),
                "owner-key".to_string(),
                "worker-1".to_string(),
                "activation-1".to_string(),
            )
        };
        let mut state = RelayClientState::default();
        let signal = state.managed_slice_activation_signal();
        assert!(!signal.has_pending());
        state.stage_managed_slice_activation_confirmation(pending());
        assert!(signal.has_pending());
        for _ in 0..MANAGED_SLICE_ACTIVATION_CONFIRMATION_MAX_ATTEMPTS {
            assert!(state
                .claim_pending_managed_slice_activation_confirmation()
                .is_some());
        }
        assert!(state
            .claim_pending_managed_slice_activation_confirmation()
            .is_none());
        assert!(state
            .pending_managed_slice_activation_confirmation
            .is_none());
        assert!(!signal.has_pending());

        state.stage_managed_slice_activation_confirmation(pending());
        assert!(signal.has_pending());
        state
            .pending_managed_slice_activation_confirmation
            .as_mut()
            .expect("pending confirmation should exist")
            .expires_at = Instant::now() - Duration::from_millis(1);
        assert!(state
            .claim_pending_managed_slice_activation_confirmation()
            .is_none());
        assert!(state
            .pending_managed_slice_activation_confirmation
            .is_none());
        assert!(!signal.has_pending());

        state.stage_managed_slice_activation_confirmation(pending());
        assert!(signal.has_pending());
        state.finish_managed_slice_activation_confirmation("slice-1", "activation-1");
        assert!(!signal.has_pending());
    }

    #[tokio::test]
    async fn disconnect_invalidates_owner_expectation_but_preserves_worker_confirmation() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        {
            let mut guard = state.write().await;
            guard.begin_managed_slice_relay_activation(
                "slice-1".to_string(),
                "worker-1".to_string(),
                "slice:dev".to_string(),
                "worker-key".to_string(),
                "activation-1".to_string(),
            );
            guard.stage_managed_slice_activation_confirmation(
                PendingManagedSliceActivationConfirmation::new(
                    "slice-1".to_string(),
                    "owner-1".to_string(),
                    "owner-key".to_string(),
                    "worker-1".to_string(),
                    "activation-1".to_string(),
                ),
            );
        }

        set_disconnected(&state).await;

        let guard = state.read().await;
        assert!(!guard.managed_slice_relay_activation_confirmed("slice-1", "activation-1"));
        assert_eq!(
            guard
                .pending_managed_slice_activation_confirmation()
                .expect("worker must confirm after reconnect")
                .activation_nonce,
            "activation-1"
        );
    }

    #[tokio::test]
    async fn disconnect_preserves_live_display_tunnels_for_reconnect_replay() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        state
            .write()
            .await
            .upsert_display_tunnel(RelayDisplayTunnelTarget {
                tunnel_id: "publication-live".to_string(),
                slice_id: "publication:session-1:public-api".to_string(),
                kind: RelayDisplayTunnelTargetKind::HttpProxy {
                    local_base_url: "http://127.0.0.1:43100/".to_string(),
                },
                expires_at_ms: u64::MAX,
                capabilities: vec!["http".to_string(), "publication".to_string()],
            });

        set_disconnected(&state).await;

        assert_eq!(
            state
                .read()
                .await
                .display_tunnel("publication-live", 1)
                .and_then(|target| target.kind.local_base_url().map(str::to_string)),
            Some("http://127.0.0.1:43100/".to_string())
        );
    }

    #[tokio::test]
    async fn saturated_display_ingress_closes_instead_of_dropping_a_fragment() {
        let mut state = RelayClientState::default();
        let (sender, mut receiver) = mpsc::channel(1);
        state.insert_display_stream("stream-1".to_string(), sender);
        let chunk = |data: &str| {
            RelayDisplayTunnelClientEvent::Chunk(RelayDisplayTunnelStreamChunk {
                stream_id: "stream-1".to_string(),
                data: data.to_string(),
                message_kind: Some("binary".to_string()),
            })
        };

        assert!(state.try_send_display_stream_event("stream-1", chunk("first")));
        assert!(!state.try_send_display_stream_event("stream-1", chunk("second")));
        assert!(state.display_stream_sender("stream-1").is_none());
        assert!(matches!(
            receiver.recv().await,
            Some(RelayDisplayTunnelClientEvent::Chunk(chunk)) if chunk.data == "first"
        ));
        assert!(receiver.recv().await.is_none());
    }

    #[tokio::test]
    async fn reconnect_replays_live_display_tunnels_with_original_capabilities() {
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        state
            .write()
            .await
            .upsert_display_tunnel(RelayDisplayTunnelTarget {
                tunnel_id: "publication-live".to_string(),
                slice_id: "publication:session-1:public-api".to_string(),
                kind: RelayDisplayTunnelTargetKind::HttpProxy {
                    local_base_url: "http://127.0.0.1:43100/".to_string(),
                },
                expires_at_ms: u64::MAX,
                capabilities: vec!["http".to_string(), "publication".to_string()],
            });
        state
            .write()
            .await
            .upsert_display_tunnel(RelayDisplayTunnelTarget {
                tunnel_id: "publication-expired".to_string(),
                slice_id: "publication:session-1:expired".to_string(),
                kind: RelayDisplayTunnelTargetKind::HttpProxy {
                    local_base_url: "http://127.0.0.1:43101/".to_string(),
                },
                expires_at_ms: 1,
                capabilities: vec!["http".to_string(), "publication".to_string()],
            });
        let (outgoing_tx, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);

        assert_eq!(
            set_connected(&state, outgoing_tx, "wss://relay.example.test".to_string())
                .await
                .expect("display tunnel replay should queue"),
            1
        );
        assert_eq!(
            priority_rx.recv().await,
            Some(RelayEnvelope::DaemonDisplayTunnelRegister {
                registration: RelayDisplayTunnelRegistration {
                    tunnel_id: "publication-live".to_string(),
                    expires_at_ms: u64::MAX,
                    capabilities: vec!["http".to_string(), "publication".to_string()],
                },
            })
        );
        assert!(state
            .read()
            .await
            .display_tunnel("publication-expired", 0)
            .is_none());
    }
}

#[cfg(feature = "test-group-surface")]
#[test]
fn peer_response_fault_waits_for_the_intended_request() {
    let mut state = RelayClientState::default();
    for forget in [false, true] {
        state.test_lose_next_browser_mutation_response(forget);
        assert_eq!(
            state.test_take_lost_peer_response_payload(TestPeerResponseKind::Other),
            None,
            "MP-08/MP-11 unrelated replies must not consume the fault"
        );
        assert_eq!(
            state.test_take_lost_peer_response_payload(TestPeerResponseKind::BrowserMutation),
            Some(forget)
        );
        assert_eq!(
            state.test_take_lost_peer_response_payload(TestPeerResponseKind::BrowserMutation),
            None
        );
    }
    state.test_lose_next_leased_steer_response();
    assert_eq!(
        state.test_take_lost_peer_response_payload(TestPeerResponseKind::LeasedPrompt),
        None
    );
    assert_eq!(
        state.test_take_lost_peer_response_payload(TestPeerResponseKind::Other),
        None
    );
    assert_eq!(
        state.test_take_lost_peer_response_payload(TestPeerResponseKind::LeasedSteer),
        Some(false)
    );
    state.test_lose_next_leased_prompt_response();
    assert_eq!(
        state.test_take_lost_peer_response_payload(TestPeerResponseKind::LeasedSteer),
        None
    );
    assert_eq!(
        state.test_take_lost_peer_response_payload(TestPeerResponseKind::LeasedPrompt),
        Some(false)
    );
}
