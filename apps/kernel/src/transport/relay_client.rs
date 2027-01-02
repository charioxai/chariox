// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot, watch, Mutex, RwLock};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, MissedTickBehavior};
#[cfg(test)]
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

use chariox_relay::protocol::{
    ClientTarget, EncryptedRelayPayload, RelayDisplayTunnelHeader, RelayDisplayTunnelOpenRequest,
    RelayDisplayTunnelResponseStart, RelayDisplayTunnelStreamChunk, RelayEnvelope, RelayError,
};

use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::runtime::event_log::{EventLog, EventRetentionPolicy, ReplayOutcome};
use crate::runtime::router::{CommandRouter, INTERACTIVE_COMMAND_QUEUE_LIMIT};
use crate::runtime_transport::command_cache::CommandResultCache;
use crate::runtime_transport::{
    WatchResult, RECENT_EVENT_LIMIT, ROOM_LIST_ROW_COALESCE_MS,
    SESSION_SNAPSHOT_RECONCILIATION_INTERVAL_TICKS, WATCH_INTERVAL_MS,
};
use crate::transport::kernel_protocol::{
    event_is_relevant_to_attachment, subscription_event_stream_id, terminal_output_event_batches,
    KernelEvent, ROOM_LIST_SENTINEL_ID, ROOM_LIST_SUBSCRIPTION_SCOPE,
};
use crate::transport::relay_crypto;
use crate::transport::relay_discovery;
use crate::transport::relay_peer::RelayPeerEvent;

mod browser_display;
mod browser_input_order;
mod cloud_presence;
mod connected_relays;
mod connection_config;
mod connection_state;
mod connector;
mod daemon_requests;
#[cfg(test)]
pub(crate) use daemon_requests::{forwarded_answer, forwarded_answer_asked, MAX_REPLY_BYTES};
mod direct_signal;
mod display_admission;
mod display_delivery;
mod display_ingress;
mod display_pump;
mod display_tunnel;
mod envelope_io;
mod events;
mod incoming_envelopes;
mod incoming_tasks;
mod kernel_resources;
pub(crate) mod local_browser;
mod ui_surface;
pub(crate) use local_browser::paired_cloud_origin;
mod metadata_client;
mod peer_client;
mod peer_direct;
mod peer_events;
pub(crate) mod peer_replay;
mod peer_requests;
mod peer_trace;
mod remote_inventory;
mod reply_notes;
mod request_errors;
mod request_timing;
mod room_terminal_stream;
pub mod rtc_dial;
mod sender_identity;
mod subscriptions;
mod turn_client;
pub(crate) use browser_input_order::{send_now_key, serve_holding, BrowserInputOrder};
use cloud_presence::CloudPresencePublisher;
#[cfg(test)]
pub(crate) use connected_relays::ConnectedWorkerRig;
#[cfg(test)]
pub(crate) use connected_relays::SlicePrivateRelayConnector;
pub(crate) use connected_relays::{
    relay_peer_client_port_for_state, relay_peer_port_for_state, ConnectedRelays,
    SlicePrivateRelayConnectors,
};
use connection_config::{relay_config_continuity, RelayConfigContinuity};
use connection_state::{
    publish_offline_and_set_disconnected, publish_transient_offline_and_set_disconnected,
    set_connected,
};
use daemon_requests::{handle_prepared_daemon_request, prepare_daemon_request};
pub(crate) use direct_signal::discover_paired_worker;
use direct_signal::paired_worker;
use display_tunnel::handle_display_tunnel_open;
use envelope_io::{
    encrypt_json_response, encrypt_peer_payload, send_outgoing_envelope,
    send_outgoing_event_envelope,
};
use events::{emit_relay_event, replay_recent_relay_events, HeartbeatLane, RelayEventRuntime};
use incoming_envelopes::{IncomingEnvelopeContext, RelayReconnectGate};
use incoming_tasks::IncomingEnvelopeTasks;
use local_browser::LocalBrowserDirect;
pub(crate) use metadata_client::MainConnection;
#[cfg(test)]
pub(crate) use peer_client::relay_peer_response_timed_out;
#[cfg(all(test, feature = "test-group-surface"))]
pub use peer_client::send_peer_request_via_connected_relay_with_timeout;
#[cfg(all(test, feature = "test-group-surface"))]
pub use peer_client::send_peer_request_via_relay;
pub use peer_client::send_peer_request_via_temporary_connection;
#[cfg(test)]
pub use peer_client::send_peer_request_via_temporary_connection_with_timeout;
#[cfg(all(test, feature = "test-group-state"))]
pub use peer_client::LEASED_PROMPT_SUBMIT_RESPONSE_TIMEOUT;
pub(crate) use peer_client::{
    enqueue_peer_request_via_connected_relay_authorized,
    enqueue_peer_request_via_connected_relay_with_timeout,
    send_peer_request_to_known_kernel_via_relay,
    send_peer_request_to_known_kernel_via_relay_with_timeout,
    send_peer_request_via_connected_relay_authenticated,
    send_peer_request_via_connected_relay_authorized,
    send_peer_request_via_temporary_connection_authenticated,
    send_peer_request_via_temporary_connection_authorized, RelayPeerResponseWaiter,
};
use peer_client::{resolve_pending_peer_response, RelayPeerResponseEnvelope};
#[cfg(test)]
pub(crate) use peer_direct::PEER_DIRECT_DISCONNECTED_CODE;
#[cfg(test)]
use peer_events::handle_daemon_peer_event;
use peer_events::pump_leased_projection_events;
use peer_requests::handle_daemon_peer_request;
#[cfg(test)]
pub(crate) use peer_requests::send_authenticated_peer_request_for_test;
use remote_inventory::{
    abort_inventory_refresh_task, inventory_refresh_wanted, remote_inventory_refresh_due,
    retain_remembered_remote_machines, spawn_remote_inventory_projection_refresh,
};
pub(crate) use remote_inventory::{
    refresh_remote_inventory_projection, retain_remembered_machines,
};
use subscriptions::{
    abort_subscription_tasks, handle_relay_subscribe, handle_relay_unsubscribe,
    RelaySubscriptionTasks,
};

pub use connection_state::RelayClientState;
pub(crate) use connection_state::RelayDisplayTunnelClientEvent;
pub(crate) use connection_state::{RelayDisplayTunnelTarget, RelayDisplayTunnelTargetKind};
pub(crate) use connector::cloud_retry_hint;
#[cfg(test)]
pub use connector::{
    run_daemon_relay_connector, run_daemon_relay_connector_with_router_and_static_relay,
};
#[cfg(test)]
pub(crate) use connector::{
    run_daemon_relay_connector_with_network,
    run_daemon_relay_connector_with_static_relay_and_network, NetworkPath,
};
pub use connector::{
    run_daemon_relay_connector_with_router, run_daemon_relay_connector_with_static_relay,
};

#[cfg(test)]
pub(crate) async fn resolve_pending_peer_response_for_test(
    state: &Arc<RwLock<RelayClientState>>,
    request_id: String,
    from_daemon_id: String,
    encrypted_response: EncryptedRelayPayload,
) {
    resolve_pending_peer_response(
        state,
        request_id,
        RelayPeerResponseEnvelope {
            from_daemon_id,
            encrypted_response: Some(encrypted_response),
            error: None,
        },
    )
    .await;
}

#[cfg(test)]
pub(crate) async fn resolve_pending_peer_error_for_test(
    state: &Arc<RwLock<RelayClientState>>,
    request_id: String,
    from_daemon_id: String,
    error: RelayError,
) {
    resolve_pending_peer_response(
        state,
        request_id,
        RelayPeerResponseEnvelope {
            from_daemon_id,
            encrypted_response: None,
            error: Some(error),
        },
    )
    .await;
}

const RELAY_HEARTBEAT_INTERVAL_TICKS: u64 = 50;
/// The heartbeat tick runs local work; the relay pings every 30 s on its own, so a heartbeat that
/// carries no registration goes out only on every sixth tick.
const RELAY_BARE_HEARTBEAT_TICKS: u64 = 6;
const RELAY_REMOTE_MACHINE_DISCOVERY_INTERVAL_TICKS: u64 = 150;
const RELAY_ROOM_LIST_INTERVAL_TICKS: u64 = 100;
const RELAY_OUTGOING_QUEUE_LIMIT: usize = 1024;
const RELAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const CLOUD_RELAY_TOKEN_REFRESH_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const CLOUD_RELAY_PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const RELAY_HEARTBEAT_APP_WORK_SLOW_THRESHOLD: Duration = Duration::from_millis(500);
const REMOTE_INVENTORY_RELAY_TIMEOUT_MS: u64 = 10_000;
const REMOTE_INVENTORY_KERNEL_PROBE_TIMEOUT_MS: u64 = 5_000;

/// How far a relay connection is from closing; its senders and its writer read it.
#[derive(Debug, Default)]
struct RelayClosing {
    /// MP-08/MP-10/MP-11: a Close is queued, so stale stream events are no longer written.
    closing: AtomicBool,
    /// The kernel is stopping. The Close it queued on the priority lane is the connection's
    /// last frame: nothing new is queued, and the writer ends once it has written that Close.
    last: AtomicBool,
}

impl RelayClosing {
    fn closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    fn refuses_new(&self) -> bool {
        self.last.load(Ordering::Acquire)
    }

    /// Whether writing `envelope` from the priority lane ends the connection.
    fn ends_with(&self, envelope: &RelayEnvelope) -> bool {
        self.refuses_new() && matches!(envelope, RelayEnvelope::Close { .. })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RelayOutgoingSender {
    priority_tx: mpsc::Sender<RelayEnvelope>,
    event_tx: mpsc::Sender<RelayEnvelope>,
    closing: Arc<RelayClosing>,
    /// Who each queued reply answers; the writer reads it.
    notes: Arc<reply_notes::ReplyNotes>,
}

impl RelayOutgoingSender {
    // MD-DISPLAY-02/04: only the admitted display producer selects this path.
    // Small input acknowledgements avoid event batching; large repair/video
    // envelopes stay on the bounded event lane so controls are not starved.
    async fn send_display_event(
        &self,
        envelope: RelayEnvelope,
    ) -> Result<(), mpsc::error::SendError<RelayEnvelope>> {
        debug_assert!(matches!(envelope, RelayEnvelope::DaemonEvent { .. }));
        if self.closing.refuses_new() {
            return Err(mpsc::error::SendError(envelope));
        }
        let small = matches!(&envelope, RelayEnvelope::DaemonEvent { encrypted_event, .. } if encrypted_event.ciphertext.len() <= 12 * 1024);
        if small {
            self.priority_tx.send(envelope).await
        } else {
            self.send_event(envelope).await
        }
    }
    fn new(
        priority_tx: mpsc::Sender<RelayEnvelope>,
        event_tx: mpsc::Sender<RelayEnvelope>,
    ) -> Self {
        Self {
            priority_tx,
            event_tx,
            closing: Arc::default(),
            notes: Arc::default(),
        }
    }

    pub(crate) fn channel(
        capacity: usize,
    ) -> (
        Self,
        mpsc::Receiver<RelayEnvelope>,
        mpsc::Receiver<RelayEnvelope>,
    ) {
        let (priority_tx, priority_rx) = mpsc::channel(capacity);
        let (event_tx, event_rx) = mpsc::channel(capacity);
        (Self::new(priority_tx, event_tx), priority_rx, event_rx)
    }

    #[allow(
        clippy::result_large_err,
        reason = "Preserve the existing try_send typed error contract"
    )]
    pub(crate) fn try_send(
        &self,
        envelope: RelayEnvelope,
    ) -> Result<(), mpsc::error::TrySendError<RelayEnvelope>> {
        if self.closing.refuses_new() {
            return Err(mpsc::error::TrySendError::Closed(envelope));
        }
        if relay_envelope_uses_event_lane(&envelope) {
            self.event_tx.try_send(envelope)
        } else {
            self.priority_tx.try_send(envelope)
        }
    }

    async fn send_event(
        &self,
        envelope: RelayEnvelope,
    ) -> Result<(), mpsc::error::SendError<RelayEnvelope>> {
        debug_assert!(relay_envelope_uses_event_lane(&envelope));
        if self.closing.refuses_new() {
            return Err(mpsc::error::SendError(envelope));
        }
        self.event_tx.send(envelope).await
    }

    /// A reply to a client's request: the writer names `origin` in its diagnostics, and a bulk
    /// reply waits while the client already has its share queued.
    async fn send_reply(&self, envelope: RelayEnvelope, origin: reply_notes::ReplyOrigin) -> bool {
        if self.closing.refuses_new() {
            return false;
        }
        let bulk = relay_envelope_uses_event_lane(&envelope);
        // The replies that hold the bulk slots are dropped with the writer's lanes and never
        // release them, so a reply waiting for a slot ends with the writer instead.
        let noted = tokio::select! {
            noted = self.notes.note(&envelope, origin, bulk) => noted,
            () = self.event_tx.closed() => return false,
        };
        let sent = self.send(envelope).await;
        if let (false, Some(key)) = (sent, noted) {
            self.notes.forget(&key);
        }
        sent
    }

    /// MP-08/MP-10/MP-11: replies wait for lane capacity; they are never dropped.
    /// Returns false only when the writer is closed.
    async fn send(&self, envelope: RelayEnvelope) -> bool {
        if self.closing.refuses_new() {
            return false;
        }
        if relay_envelope_uses_event_lane(&envelope) {
            self.event_tx.send(envelope).await.is_ok()
        } else {
            self.priority_tx.send(envelope).await.is_ok()
        }
    }

    // MP-08/MP-10/MP-11: discard stale stream events during reconnect,
    // including coalesced events, but retain every queued reply and Close.
    #[cfg(test)]
    fn should_write(&self, envelope: &RelayEnvelope) -> bool {
        relay_envelope_should_write(envelope, self.closing.closing())
    }

    /// MP-08/MP-10/MP-11: a deferred reconnect Close follows every queued bulk
    /// reply through the FIFO event lane instead of overtaking it.
    /// Returns false only when the writer is closed.
    fn send_after_queued_events(&self, envelope: RelayEnvelope) -> bool {
        if self.closing.refuses_new() {
            return false;
        }
        self.closing.closing.store(true, Ordering::Release);
        match self.event_tx.try_send(envelope) {
            Err(mpsc::error::TrySendError::Full(envelope)) => {
                let event_tx = self.event_tx.clone();
                tokio::spawn(async move { event_tx.send(envelope).await });
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
            Ok(()) => true,
        }
    }

    /// The kernel is stopping: `close` goes behind what the priority lane already holds and is
    /// the last frame the writer writes. From here on every send is refused, so nothing (a
    /// metadata query, a reply) is queued or written after it. Returns false only when the
    /// writer is closed.
    fn queue_last_close(&self, close: RelayEnvelope) -> bool {
        debug_assert!(matches!(close, RelayEnvelope::Close { .. }));
        self.closing.closing.store(true, Ordering::Release);
        self.closing.last.store(true, Ordering::Release);
        match self.priority_tx.try_send(close) {
            Err(mpsc::error::TrySendError::Full(close)) => {
                let priority_tx = self.priority_tx.clone();
                tokio::spawn(async move { priority_tx.send(close).await });
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
            Ok(()) => true,
        }
    }
}

fn relay_envelope_should_write(envelope: &RelayEnvelope, closing: bool) -> bool {
    // Leased peer events carry projections whose cursor already advanced.
    !closing || !matches!(envelope, RelayEnvelope::DaemonEvent { .. })
}

fn relay_envelope_uses_event_lane(envelope: &RelayEnvelope) -> bool {
    // MP-08 / MP-10 / MP-11: bulk encrypted replies (catalogues, history,
    // captures) and bulk peer requests (file chunks) must not fill the priority
    // queue ahead of Computer control and small requests.
    // The relay remains opaque; classify size without inspecting the payload.
    if matches!(envelope, RelayEnvelope::DaemonResponse { encrypted_response: Some(payload), .. }
        | RelayEnvelope::ClientResponse { encrypted_response: Some(payload), .. }
        | RelayEnvelope::DaemonIncomingPeerResponse { encrypted_response: Some(payload), .. }
        | RelayEnvelope::DaemonPeerRequest { encrypted_request: payload, .. }
        if payload.ciphertext.len() > 64 * 1024)
    {
        return true;
    }
    matches!(
        envelope,
        RelayEnvelope::DaemonEvent { .. }
            | RelayEnvelope::DaemonPeerEvent { .. }
            | RelayEnvelope::DaemonDisplayTunnelChunk { .. }
            | RelayEnvelope::DaemonDisplayTunnelClose { .. }
            | RelayEnvelope::DaemonDisplayTunnelClientChunk { .. }
    )
}

type RelayCommandResultCache = Arc<CommandResultCache>;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod admission_drill;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;
