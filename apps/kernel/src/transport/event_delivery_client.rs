// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chariox_event_protocol::{
    AedsToKernelMessage, KernelToAedsMessage, EVENT_DELIVERY_PROTOCOL_VERSION,
};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use crate::transport::gateway_identity::GatewayIdentity;

#[derive(Clone)]
pub(crate) struct EventDeliveryClientConfig {
    pub url: Option<String>,
    pub identity: GatewayIdentity,
    pub environment_id: String,
    pub generator_management_targets:
        BTreeMap<String, crate::config::EventGeneratorManagementTarget>,
    pub config_projection: DaemonConfigProjectionStore,
}

impl EventDeliveryClientConfig {
    fn kernel_id(&self) -> String {
        self.identity.kernel_id()
    }
}

/// Rate-limits repeated identical unacknowledged-delivery warnings (e.g. inbox backpressure
/// retries) so sustained saturation stays visible without flooding daemon logs.
struct UnackedWarningLimiter {
    interval: Duration,
    last_error: Option<String>,
    last_emitted_at: Option<Instant>,
    suppressed: u64,
}

impl UnackedWarningLimiter {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_error: None,
            last_emitted_at: None,
            suppressed: 0,
        }
    }

    fn record(&mut self, error: &str, now: Instant) -> Option<u64> {
        let same_error = self.last_error.as_deref() == Some(error);
        let within_interval = self
            .last_emitted_at
            .is_some_and(|at| now.saturating_duration_since(at) < self.interval);
        if same_error && within_interval {
            self.suppressed = self.suppressed.saturating_add(1);
            return None;
        }
        let suppressed = std::mem::take(&mut self.suppressed);
        self.last_error = Some(error.to_owned());
        self.last_emitted_at = Some(now);
        Some(suppressed)
    }
}

use crate::boundary_stores::{record_event_delivery_connected, record_event_delivery_disconnected};

/// How long the connector stops reading AEDS frames for one delivery that found the acceptance
/// queue full. A worker that makes room sooner ends the wait; one stalled for longer costs that
/// delivery its acknowledgement, so AEDS redelivers it and the frames behind it are read.
const FULL_QUEUE_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct DeliveryAcceptanceRequest {
    delivery: chariox_event_protocol::EventDeliveryEnvelope,
    result_tx: mpsc::UnboundedSender<DeliveryAcceptanceResult>,
}

type DeliveryAcceptanceResult = (String, Duration, Result<(), String>);
type DeliveryAcceptor =
    Arc<dyn Fn(chariox_event_protocol::EventDeliveryEnvelope) -> Result<(), String> + Send + Sync>;

#[derive(Debug)]
enum DeliveryQueueError {
    Closed,
    /// The request comes back: its delivery is still to be queued or left unacknowledged.
    Full(Box<DeliveryAcceptanceRequest>),
}

#[derive(Clone)]
struct DeliveryAcceptanceQueue {
    sender: mpsc::Sender<DeliveryAcceptanceRequest>,
    full_wait: Duration,
}

impl DeliveryAcceptanceQueue {
    fn new(runtime_state: KernelRuntimeState, kernel_id: String, environment_id: String) -> Self {
        Self::with_acceptor(Arc::new(move |delivery| {
            runtime_state.accept_event_delivery(delivery, &kernel_id, &environment_id)
        }))
    }

    fn with_acceptor(acceptor: DeliveryAcceptor) -> Self {
        let (sender, mut receiver) = mpsc::channel::<DeliveryAcceptanceRequest>(32);
        tokio::spawn(async move {
            while let Some(request) = receiver.recv().await {
                let delivery_id = request.delivery.delivery_id.clone();
                let started_at = Instant::now();
                let acceptor = acceptor.clone();
                let result = tokio::task::spawn_blocking(move || acceptor(request.delivery))
                    .await
                    .map_err(|error| format!("event delivery worker failed: {error}"))
                    .and_then(|result| result);
                let _ = request
                    .result_tx
                    .send((delivery_id, started_at.elapsed(), result));
            }
        });
        Self {
            sender,
            full_wait: FULL_QUEUE_WAIT,
        }
    }

    #[cfg(test)]
    fn with_full_wait(mut self, full_wait: Duration) -> Self {
        self.full_wait = full_wait;
        self
    }

    fn try_enqueue(
        &self,
        delivery: chariox_event_protocol::EventDeliveryEnvelope,
        result_tx: mpsc::UnboundedSender<DeliveryAcceptanceResult>,
    ) -> Result<(), DeliveryQueueError> {
        self.sender
            .try_send(DeliveryAcceptanceRequest {
                delivery,
                result_tx,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Closed(_) => DeliveryQueueError::Closed,
                mpsc::error::TrySendError::Full(request) => {
                    DeliveryQueueError::Full(Box::new(request))
                }
            })
    }

    /// Waits for the worker to make room for one more delivery. Dropping the wait loses
    /// nothing.
    async fn room(&self) -> Result<mpsc::Permit<'_, DeliveryAcceptanceRequest>, String> {
        self.sender
            .reserve()
            .await
            .map_err(|_| "event delivery worker stopped".to_string())
    }
}

pub(crate) async fn run_event_delivery_connector(
    runtime_state: KernelRuntimeState,
    config: EventDeliveryClientConfig,
    shutdown: watch::Receiver<bool>,
) {
    let delivery_queue = DeliveryAcceptanceQueue::new(
        runtime_state.clone(),
        config.kernel_id(),
        config.environment_id.clone(),
    );
    run_event_delivery_connector_with_queue(runtime_state, config, shutdown, delivery_queue).await;
}

fn current_delivery_url(config: &EventDeliveryClientConfig) -> Option<String> {
    config
        .config_projection
        .snapshot()
        .event_delivery_url
        .or_else(|| config.url.clone())
}

pub(crate) fn event_delivery_websocket_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("https://") {
        return Ok(format!("wss://{rest}"));
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        return Ok(format!("ws://{rest}"));
    }
    if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        return Ok(trimmed.to_owned());
    }
    Err("unsupported event delivery URL scheme".to_string())
}

async fn run_event_delivery_connector_with_queue(
    runtime_state: KernelRuntimeState,
    config: EventDeliveryClientConfig,
    mut shutdown: watch::Receiver<bool>,
    delivery_queue: DeliveryAcceptanceQueue,
) {
    let mut retry = Duration::from_secs(1);
    let mut logged_unconfigured = false;
    // This worker is deliberately owned by the connector, not by an individual
    // WebSocket connection. A reconnect must not create a second acceptance
    // worker that can race receipt persistence for the same delivery.
    let mut aegs_reconciliation = tokio::time::interval(Duration::from_secs(30));
    aegs_reconciliation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if *shutdown.borrow() {
            return;
        }
        let config_seq = config.config_projection.change_sequence();
        let Some(url) = current_delivery_url(&config) else {
            record_disconnected(None);
            if !logged_unconfigured {
                logged_unconfigured = true;
                crate::logging::info_with_fields(
                    "daemon.event_delivery",
                    "event delivery is ready with no AEDS configured",
                    serde_json::json!({
                        "phase": "event_ready",
                        "configured": false,
                    }),
                );
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = config.config_projection.wait_for_change_after(config_seq) => {
                    retry = Duration::from_secs(1);
                }
            }
            continue;
        };
        logged_unconfigured = false;
        if let Err(error) = reconcile_aegs_subscriptions(&runtime_state, &config).await {
            crate::logging::warn_with_fields(
                "daemon.event_generation",
                "AEGS subscription reconciliation failed",
                serde_json::json!({"error": error}),
            );
        }
        match connect_once(
            &runtime_state,
            &config,
            &url,
            config_seq,
            shutdown.clone(),
            &delivery_queue,
        )
        .await
        {
            Ok(()) => retry = Duration::from_secs(1),
            Err(error) => {
                record_disconnected(Some(error.clone()));
                crate::logging::warn_with_fields(
                    "daemon.event_delivery",
                    "AEDS connection ended",
                    serde_json::json!({
                        "url": url,
                        "error": error,
                        "retry_ms": retry.as_millis(),
                    }),
                );
            }
        }
        if current_delivery_url(&config).as_deref() != Some(url.as_str()) {
            retry = Duration::from_secs(1);
            continue;
        }
        let post_seq = config.config_projection.change_sequence();
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = config.config_projection.wait_for_change_after(post_seq) => {
                retry = Duration::from_secs(1);
                continue;
            }
            _ = tokio::time::sleep(retry) => {}
            _ = aegs_reconciliation.tick() => {
                if let Err(error) = reconcile_aegs_subscriptions(&runtime_state, &config).await {
                    crate::logging::warn_with_fields(
                        "daemon.event_generation",
                        "AEGS subscription reconciliation failed",
                        serde_json::json!({"error": error}),
                    );
                }
            }
        }
        retry = (retry * 2).min(Duration::from_secs(30));
    }
}

async fn connect_once(
    runtime_state: &KernelRuntimeState,
    config: &EventDeliveryClientConfig,
    url: &str,
    mut config_seq: u64,
    mut shutdown: watch::Receiver<bool>,
    delivery_queue: &DeliveryAcceptanceQueue,
) -> Result<(), String> {
    let ws_url = event_delivery_websocket_url(url)?;
    let request = ws_url
        .into_client_request()
        .map_err(|error| format!("invalid AEDS URL: {error}"))?;
    let (websocket, _) = crate::outbound_dial::connect_websocket(request)
        .await
        .map_err(|_| {
            crate::runtime::event_catalog_control::EVENT_SERVICE_UNREACHABLE_MESSAGE.to_string()
        })?;
    let (mut sink, mut stream) = websocket.split();
    let kernel_id = config.kernel_id();
    let nonce = receive_challenge(&mut stream).await?;
    let mut environments =
        runtime_state.event_delivery_resumes(&kernel_id, &config.environment_id)?;
    let mut route_signature =
        serde_json::to_string(&environments).map_err(|error| error.to_string())?;
    send(
        &mut sink,
        &config.identity.hello(
            EVENT_DELIVERY_PROTOCOL_VERSION,
            &nonce,
            environments.clone(),
        )?,
    )
    .await?;
    let mut reconciliation = tokio::time::interval(Duration::from_secs(5));
    reconciliation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut aegs_reconciliation = tokio::time::interval(Duration::from_secs(30));
    aegs_reconciliation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut kernel_heartbeat = tokio::time::interval(Duration::from_secs(5));
    kernel_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut aeds_ready = false;
    let mut event_ready_logged = false;
    let (delivery_result_tx, mut delivery_result_rx) =
        mpsc::unbounded_channel::<(String, Duration, Result<(), String>)>();
    let mut pending_delivery_ids = std::collections::BTreeSet::new();
    let mut unacked_warning_limiter = UnackedWarningLimiter::new(Duration::from_secs(30));
    let mut full_queue_warning_limiter = UnackedWarningLimiter::new(Duration::from_secs(30));
    // A delivery that found the acceptance queue full, and until when it waits for room. No AEDS
    // frame is read meanwhile: the socket slows AEDS down, where dropping the delivery at once
    // made AEDS redeliver into the same full queue.
    let mut waiting_delivery: Option<(Box<DeliveryAcceptanceRequest>, tokio::time::Instant)> = None;
    loop {
        let room_deadline = waiting_delivery
            .as_ref()
            .map_or_else(tokio::time::Instant::now, |(_, deadline)| *deadline);
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            _ = config.config_projection.wait_for_change_after(config_seq) => {
                config_seq = config.config_projection.change_sequence();
                if current_delivery_url(config).as_deref() != Some(url) {
                    record_disconnected(None);
                    return Ok(());
                }
            }
            room = delivery_queue.room(), if waiting_delivery.is_some() => {
                let room = room?;
                if let Some((request, _)) = waiting_delivery.take() {
                    room.send(*request);
                }
            }
            _ = tokio::time::sleep_until(room_deadline), if waiting_delivery.is_some() => {
                if let Some((request, _)) = waiting_delivery.take() {
                    let delivery_id = request.delivery.delivery_id;
                    pending_delivery_ids.remove(&delivery_id);
                    if let Some(suppressed) = full_queue_warning_limiter
                        .record("acceptance queue is full", Instant::now())
                    {
                        crate::logging::warn_with_fields(
                            "daemon.event_delivery",
                            "event delivery acceptance queue is full; leaving delivery unacknowledged",
                            serde_json::json!({
                                "delivery_id": delivery_id,
                                "waited_ms": delivery_queue.full_wait.as_millis(),
                                "suppressed_similar_warnings": suppressed,
                            }),
                        );
                    }
                }
            }
            message = stream.next(), if waiting_delivery.is_none() => {
                let Some(message) = message else {
                    return Err("AEDS closed the connection".to_string());
                };
                let message = message.map_err(|error| error.to_string())?;
                if message.is_close() {
                    return Err("AEDS closed the connection".to_string());
                }
                let text = message.to_text().map_err(|error| error.to_string())?;
                let message: AedsToKernelMessage =
                    serde_json::from_str(text).map_err(|error| format!("invalid AEDS message: {error}"))?;
                match message {
                    AedsToKernelMessage::Challenge { .. } => {
                        return Err("AEDS sent a second challenge".to_string());
                    }
                    AedsToKernelMessage::HelloAccepted { protocol_version, heartbeat_interval_ms } => {
                        if protocol_version != EVENT_DELIVERY_PROTOCOL_VERSION {
                            return Err(format!("AEDS negotiated unsupported protocol {protocol_version}"));
                        }
                        let server_interval = Duration::from_millis(heartbeat_interval_ms.max(1_000));
                        let client_interval = (server_interval / 3).clamp(
                            Duration::from_secs(1),
                            Duration::from_secs(10),
                        );
                        kernel_heartbeat = tokio::time::interval(client_interval);
                        kernel_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        kernel_heartbeat.reset();
                        aeds_ready = true;
                        crate::logging::info_with_fields(
                            "daemon.event_delivery",
                            "AEDS connection established",
                            serde_json::json!({"url": url}),
                        );
                        record_connected();
                    }
                    AedsToKernelMessage::RoutesReconciled { conflicts, .. } => {
                        runtime_state.apply_event_route_conflicts(&conflicts);
                        if !event_ready_logged {
                            event_ready_logged = true;
                            crate::logging::info_with_fields(
                                "daemon.event_delivery",
                                "event delivery routes reconciled",
                                serde_json::json!({
                                    "phase": "event_ready",
                                    "configured": true,
                                    "url": url,
                                }),
                            );
                        }
                        for conflict in conflicts {
                            crate::logging::warn_with_fields(
                                "daemon.event_delivery",
                                "AEDS rejected a duplicate environment route",
                                serde_json::json!({
                                    "environment_id": conflict.environment_id,
                                    "event_interest_key": conflict.event_interest_key,
                                    "requested_binding_id": conflict.requested_binding_id,
                                    "existing_binding_id": conflict.existing_binding_id,
                                    "existing_publication_id": conflict.existing_publication_id,
                                }),
                            );
                        }
                    }
                    AedsToKernelMessage::Delivery { delivery } => {
                        if !pending_delivery_ids.insert(delivery.delivery_id.clone()) {
                            crate::logging::debug_with_fields(
                                "daemon.event_delivery",
                                "ignoring duplicate in-flight AEDS delivery",
                                serde_json::json!({"delivery_id": delivery.delivery_id}),
                            );
                            continue;
                        }
                        match delivery_queue.try_enqueue(delivery, delivery_result_tx.clone()) {
                            Ok(()) => {}
                            Err(DeliveryQueueError::Closed) => {
                                return Err("event delivery worker stopped".to_string());
                            }
                            Err(DeliveryQueueError::Full(request)) => {
                                waiting_delivery = Some((
                                    request,
                                    tokio::time::Instant::now() + delivery_queue.full_wait,
                                ));
                            }
                        }
                    }
                    AedsToKernelMessage::Heartbeat { at_ms } => {
                        send(&mut sink, &KernelToAedsMessage::Heartbeat { at_ms }).await?;
                    }
                    AedsToKernelMessage::Error { code, message, retryable } => {
                        if !retryable {
                            if is_not_admitted_error_code(&code) {
                                return Err(
                                    crate::runtime::event_catalog_control::EVENT_SERVICE_NOT_ADMITTED_MESSAGE
                                        .to_string(),
                                );
                            }
                            return Err(format!("AEDS error {code}: {message}"));
                        }
                        crate::logging::warn_with_fields(
                            "daemon.event_delivery",
                            "retryable AEDS error",
                            serde_json::json!({"code": code, "message": message}),
                        );
                    }
                }
            }
            Some((delivery_id, elapsed, result)) = delivery_result_rx.recv() => {
                pending_delivery_ids.remove(&delivery_id);
                match result {
                    Ok(_) => {
                        crate::logging::info_with_fields(
                            "daemon.event_delivery",
                            "event delivery durably accepted",
                            serde_json::json!({
                                "delivery_id": delivery_id,
                                "acceptance_ms": elapsed.as_millis(),
                            }),
                        );
                        send(&mut sink, &KernelToAedsMessage::Ack {
                            delivery_id,
                        }).await?;
                    }
                    Err(error) => {
                        if let Some(suppressed) =
                            unacked_warning_limiter.record(&error, Instant::now())
                        {
                            crate::logging::warn_with_fields(
                                "daemon.event_delivery",
                                "AEDS delivery was not acknowledged",
                                serde_json::json!({
                                    "delivery_id": delivery_id,
                                    "error": error,
                                    "acceptance_ms": elapsed.as_millis(),
                                    "suppressed_similar_warnings": suppressed,
                                }),
                            );
                        }
                        #[cfg(test)]
                        notify_test_rejected_delivery(&delivery_id);
                    }
                }
            }
            _ = reconciliation.tick() => {
                // A failed read skips this round; the last claims stay.
                let next = match runtime_state.event_delivery_resumes(
                    &kernel_id,
                    &config.environment_id,
                ) {
                    Ok(next) => next,
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.event_delivery",
                            "event route reconciliation skipped",
                            serde_json::json!({"error": error}),
                        );
                        continue;
                    }
                };
                environments = next;
                let next_signature =
                    serde_json::to_string(&environments).map_err(|error| error.to_string())?;
                if next_signature != route_signature {
                    send(
                        &mut sink,
                        &KernelToAedsMessage::ReconcileRoutes {
                            environments: environments.clone(),
                        },
                    )
                    .await?;
                    route_signature = next_signature;
                }
            }
            _ = aegs_reconciliation.tick() => {
                if let Err(error) = reconcile_aegs_subscriptions(runtime_state, config).await {
                    crate::logging::warn_with_fields(
                        "daemon.event_generation",
                        "AEGS subscription reconciliation failed",
                        serde_json::json!({"error": error}),
                    );
                }
            }
            _ = kernel_heartbeat.tick(), if aeds_ready => {
                send(&mut sink, &KernelToAedsMessage::Heartbeat {
                    at_ms: crate::session::unix_epoch_ms(),
                }).await?;
            }
        }
    }
}

/// One reconciliation per generator and record owner: the kernel signs each
/// with its own key and names the owner the connection record carries, so a
/// kernel holding copies of several owners' connections claims each under its
/// own owner and an owner without a record is never named.
async fn reconcile_aegs_subscriptions(
    runtime_state: &KernelRuntimeState,
    config: &EventDeliveryClientConfig,
) -> Result<(), String> {
    let mut generator_management_targets = config.generator_management_targets.clone();
    let claim_sets = runtime_state
        .event_generator_subscription_claims(&config.kernel_id(), &config.environment_id)?;
    // Each generator reconciles on its own: one that is down, unresolvable, or
    // refuses must not keep the others from receiving their subscriptions.
    let mut failures = Vec::new();
    let generator_ids = claim_sets
        .keys()
        .map(|set| set.generator_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    for generator_id in &generator_ids {
        let current_config = config.config_projection.snapshot();
        let caller_user_id = current_config
            .cloud_relay
            .as_ref()
            .map(|profile| profile.user_id.as_str())
            .unwrap_or("kernel");
        let request = crate::local::LocalDaemonRequest::ListEventConnections(
            crate::local::ListEventConnectionsRequest {
                generator_id: Some(generator_id.clone()),
                cursor: None,
                limit: 1,
            },
        );
        match crate::runtime::event_catalog_control::resolve_event_generator_management_targets(
            runtime_state,
            &config.config_projection,
            &current_config,
            caller_user_id,
            &request,
        )
        .await
        {
            Ok(targets) => generator_management_targets.extend(targets),
            Err(error) => failures.push(format!("{generator_id}: {error}")),
        }
    }
    for (set, claims) in claim_sets {
        let generator_id = set.generator_id;
        let request = chariox_event_protocol::AegsSubscriptionReconcileRequest {
            owner_id: set.owner_id,
            generator_id: generator_id.clone(),
            subscriptions: claims,
        };
        let target = match crate::runtime::event_catalog_control::event_generator_management_target(
            &generator_management_targets,
            &generator_id,
        ) {
            Ok(target) => target.clone(),
            Err(error) => {
                failures.push(error.to_string());
                continue;
            }
        };
        let identity = config.identity.clone();
        let result =
            tokio::task::spawn_blocking(move || reconcile_one_owner(&identity, &target, &request))
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result);
        if let Err(error) = result {
            failures.push(error);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// The code of an AEGS error response, which is all a log needs of a refusal.
fn aegs_error_code(response: ureq::Response) -> Option<String> {
    let body: serde_json::Value = serde_json::from_str(&response.into_string().ok()?).ok()?;
    body["error"]["code"].as_str().map(str::to_string)
}

fn reconcile_one_owner(
    identity: &GatewayIdentity,
    target: &crate::config::EventGeneratorManagementTarget,
    request: &chariox_event_protocol::AegsSubscriptionReconcileRequest,
) -> Result<(), String> {
    let generator_id = &request.generator_id;
    let path = "/v1/subscriptions/reconcile";
    let encoded = serde_json::to_string(request).map_err(|error| error.to_string())?;
    let headers = identity.management_headers(
        "PUT",
        path,
        generator_id,
        &request.owner_id,
        encoded.as_bytes(),
    )?;
    let mut http_request =
        crate::runtime::event_catalog_control::aegs_management_agent_builder(target)
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(10))
            .timeout_write(Duration::from_secs(10))
            .build()
            .put(&format!("{}{path}", target.url));
    for (name, value) in &headers {
        http_request = http_request.set(name, value);
    }
    let response = match http_request
        .set("content-type", "application/json")
        .send_string(&encoded)
    {
        Ok(response) => response,
        Err(ureq::Error::Status(status, response)) => {
            // The owner id is a secret: the log names the generator, the HTTP
            // status and the typed code, never the owner.
            let code = aegs_error_code(response);
            crate::logging::warn_with_fields(
                "daemon.event_delivery",
                "AEGS refused a reconciliation",
                serde_json::json!({
                    "generator_id": generator_id,
                    "status": status,
                    "code": code,
                }),
            );
            return Err(format!("AEGS {generator_id} refused the reconciliation"));
        }
        Err(error) => {
            return Err(format!(
                "AEGS {generator_id} reconciliation request failed: {error}"
            ));
        }
    };
    let response_body = response.into_string().map_err(|error| error.to_string())?;
    let response: chariox_event_protocol::AegsSubscriptionReconcileResponse =
        serde_json::from_str(&response_body)
            .map_err(|error| format!("AEGS {generator_id} response is invalid: {error}"))?;
    if !response.authoritative {
        return Err(format!(
            "AEGS {generator_id} did not accept authoritative reconciliation"
        ));
    }
    for refused in &response.refused {
        crate::logging::warn_with_fields(
            "daemon.event_delivery",
            "AEGS refused a subscription",
            serde_json::json!({
                "generator_id": generator_id,
                "binding_id": refused.binding_id,
                "reason": refused.reason,
            }),
        );
    }
    Ok(())
}

fn record_connected() {
    record_event_delivery_connected(crate::session::unix_epoch_ms());
}

fn record_disconnected(error: Option<String>) {
    record_event_delivery_disconnected(error);
}

fn is_not_admitted_error_code(code: &str) -> bool {
    matches!(
        code,
        "kernel_not_admitted" | "not_admitted" | "unauthorized"
    )
}

/// AEDS speaks first: a single-use nonce the hello must sign.
async fn receive_challenge<S>(stream: &mut S) -> Result<String, String>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let first = tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .map_err(|_| "AEDS did not send a challenge".to_string())?
        .ok_or_else(|| "AEDS closed the connection before its challenge".to_string())?
        .map_err(|error| error.to_string())?;
    let text = first.to_text().map_err(|error| error.to_string())?;
    match serde_json::from_str::<AedsToKernelMessage>(text)
        .map_err(|error| format!("invalid AEDS message: {error}"))?
    {
        AedsToKernelMessage::Challenge { nonce } => Ok(nonce),
        AedsToKernelMessage::Error { code, .. } => {
            if is_not_admitted_error_code(&code) {
                Err(
                    crate::runtime::event_catalog_control::EVENT_SERVICE_NOT_ADMITTED_MESSAGE
                        .to_string(),
                )
            } else {
                Err(format!("AEDS refused the connection: {code}"))
            }
        }
        _ => Err("AEDS did not open with a challenge".to_string()),
    }
}

async fn send<S>(sink: &mut S, message: &KernelToAedsMessage) -> Result<(), String>
where
    S: futures_util::Sink<Message> + Unpin,
    S::Error: std::fmt::Display,
{
    let encoded = serde_json::to_string(message).map_err(|error| error.to_string())?;
    sink.send(Message::Text(encoded.into()))
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
static TEST_REJECTED_DELIVERY_TX: std::sync::Mutex<Option<mpsc::UnboundedSender<String>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn notify_test_rejected_delivery(delivery_id: &str) {
    if let Some(tx) = TEST_REJECTED_DELIVERY_TX
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        let _ = tx.send(delivery_id.to_owned());
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    /// An AEDS stand-in speaks first: the challenge a kernel must sign.
    async fn send_challenge(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) {
        socket
            .send(Message::Text(
                serde_json::to_string(&AedsToKernelMessage::Challenge {
                    nonce: "fixture-nonce".to_string(),
                })
                .expect("encode challenge")
                .into(),
            ))
            .await
            .expect("send challenge");
    }

    fn delivery(delivery_id: &str) -> chariox_event_protocol::EventDeliveryEnvelope {
        chariox_event_protocol::EventDeliveryEnvelope {
            delivery_id: delivery_id.to_string(),
            binding_id: "binding-1".to_string(),
            event_type: "test.event".to_string(),
            event_type_version: 1,
            occurrence_id: format!("occurrence-{delivery_id}"),
            occurred_at: "2026-08-15T00:00:00Z".to_string(),
            prompt: "test".to_string(),
            data: None,
            artifacts: Vec::new(),
            metadata: serde_json::Value::Null,
            reply_context: None,
            expires_at_ms: u64::MAX,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn acceptance_worker_serializes_reconnect_retry_and_ack_after_first_acceptance() {
        let calls = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let persisted_delivery_count = Arc::new(AtomicUsize::new(0));
        let accepted_delivery_ids =
            Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        let acceptor: DeliveryAcceptor = {
            let calls = calls.clone();
            let active = active.clone();
            let max_active = max_active.clone();
            let persisted_delivery_count = persisted_delivery_count.clone();
            let accepted_delivery_ids = accepted_delivery_ids.clone();
            Arc::new(move |delivery| {
                calls.fetch_add(1, Ordering::SeqCst);
                let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(current, Ordering::SeqCst);
                if calls.load(Ordering::SeqCst) == 1 {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if accepted_delivery_ids
                    .lock()
                    .expect("accepted delivery set should not be poisoned")
                    .insert(delivery.delivery_id)
                {
                    // Model the receipt-plus-enqueue transaction that the real
                    // acceptance function commits before its caller can ACK.
                    persisted_delivery_count.fetch_add(1, Ordering::SeqCst);
                }
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            })
        };
        let queue = DeliveryAcceptanceQueue::with_acceptor(acceptor);

        let (first_result_tx, first_result_rx) = mpsc::unbounded_channel();
        queue
            .try_enqueue(delivery("first"), first_result_tx)
            .expect("first delivery should enqueue");
        drop(first_result_rx);
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let (second_result_tx, mut second_result_rx) = mpsc::unbounded_channel();
        queue
            .try_enqueue(delivery("first"), second_result_tx)
            .expect("reconnect retry should enqueue");
        let (delivery_id, _, result) =
            tokio::time::timeout(Duration::from_secs(2), second_result_rx.recv())
                .await
                .expect("second delivery should complete")
                .expect("acceptance result should be sent");

        assert_eq!(delivery_id, "first");
        assert!(result.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(persisted_delivery_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn connector_reconnects_and_acks_only_after_serialized_acceptance() {
        let runtime_state = runtime_state_from_app(
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                .expect("test daemon should bootstrap"),
        );
        let started = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let persisted = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        let second_delivery_sent = Arc::new(tokio::sync::Notify::new());
        let early_ack_checked = Arc::new(tokio::sync::Notify::new());
        let early_ack = Arc::new(AtomicUsize::new(0));
        let ack_received = Arc::new(tokio::sync::Notify::new());
        let acceptor: DeliveryAcceptor = {
            let started = started.clone();
            let release = release.clone();
            let persisted = persisted.clone();
            let seen = seen.clone();
            Arc::new(move |delivery| {
                {
                    let (lock, cv) = &*started;
                    *lock.lock().expect("started lock should not be poisoned") = true;
                    cv.notify_all();
                }
                {
                    let (lock, cv) = &*release;
                    let mut released = lock.lock().expect("release lock should not be poisoned");
                    while !*released {
                        released = cv
                            .wait(released)
                            .expect("release wait should not be poisoned");
                    }
                }
                if seen
                    .lock()
                    .expect("delivery set should not be poisoned")
                    .insert(delivery.delivery_id)
                {
                    persisted.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            })
        };
        let delivery_queue = DeliveryAcceptanceQueue::with_acceptor(acceptor);
        let delivery = delivery("reconnect");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind AEDS fixture");
        let address = listener.local_addr().expect("resolve AEDS fixture");
        let server_delivery = delivery.clone();
        let server_second_delivery_sent = second_delivery_sent.clone();
        let server_early_ack_checked = early_ack_checked.clone();
        let server_early_ack = early_ack.clone();
        let server_ack_received = ack_received.clone();
        let server = tokio::spawn(async move {
            for connection_index in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept kernel connection");
                let mut socket = tokio_tungstenite::accept_async(stream)
                    .await
                    .expect("upgrade AEDS fixture connection");
                send_challenge(&mut socket).await;
                socket
                    .next()
                    .await
                    .expect("kernel should send hello")
                    .expect("hello should be readable");
                socket
                    .send(Message::Text(
                        serde_json::to_string(&AedsToKernelMessage::HelloAccepted {
                            protocol_version: EVENT_DELIVERY_PROTOCOL_VERSION,
                            heartbeat_interval_ms: 15_000,
                        })
                        .expect("encode hello acceptance")
                        .into(),
                    ))
                    .await
                    .expect("send hello acceptance");
                socket
                    .send(Message::Text(
                        serde_json::to_string(&AedsToKernelMessage::Delivery {
                            delivery: server_delivery.clone(),
                        })
                        .expect("encode delivery")
                        .into(),
                    ))
                    .await
                    .expect("send delivery");
                if connection_index == 0 {
                    // Simulate the AEDS socket dying while acceptance is still blocked.
                    drop(socket);
                    continue;
                }
                server_second_delivery_sent.notify_one();
                if tokio::time::timeout(Duration::from_millis(200), socket.next())
                    .await
                    .is_ok()
                {
                    server_early_ack.fetch_add(1, Ordering::SeqCst);
                }
                server_early_ack_checked.notify_one();
                loop {
                    let message = socket
                        .next()
                        .await
                        .expect("kernel should acknowledge retry")
                        .expect("ack should be readable");
                    let text = message.to_text().expect("ack should be text");
                    if matches!(
                        serde_json::from_str::<KernelToAedsMessage>(text)
                            .expect("decode kernel message"),
                        KernelToAedsMessage::Ack { .. }
                    ) {
                        server_ack_received.notify_one();
                        break;
                    }
                }
            }
        });
        let config = EventDeliveryClientConfig {
            url: Some(format!("ws://{address}")),
            identity: GatewayIdentity::from_config(&crate::config::DaemonConfig::for_tests()),
            environment_id: "environment-test".to_string(),
            generator_management_targets: BTreeMap::new(),
            config_projection: DaemonConfigProjectionStore::new(
                crate::config::DaemonConfig::for_tests(),
            ),
        };
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector_with_queue(
            runtime_state,
            config,
            shutdown_rx,
            delivery_queue,
        ));
        second_delivery_sent.notified().await;
        {
            let (lock, cv) = &*started;
            let mut has_started = lock.lock().expect("started lock should not be poisoned");
            while !*has_started {
                has_started = cv
                    .wait(has_started)
                    .expect("started wait should not be poisoned");
            }
        }
        early_ack_checked.notified().await;
        assert_eq!(early_ack.load(Ordering::SeqCst), 0);
        {
            let (lock, cv) = &*release;
            *lock.lock().expect("release lock should not be poisoned") = true;
            cv.notify_all();
        }
        ack_received.notified().await;
        assert_eq!(persisted.load(Ordering::SeqCst), 1);
        shutdown_tx.send(true).expect("stop connector");
        connector.await.expect("join connector");
        server.await.expect("join AEDS fixture");
        assert_eq!(persisted.load(Ordering::SeqCst), 1);
    }

    /// An acceptance worker that accepts nothing until it is opened, then records what it
    /// accepts in order.
    #[derive(Default)]
    struct StalledWorker {
        started: (std::sync::Mutex<bool>, std::sync::Condvar),
        open: (std::sync::Mutex<bool>, std::sync::Condvar),
        accepted: std::sync::Mutex<Vec<String>>,
    }

    impl StalledWorker {
        fn acceptor(self: &Arc<Self>) -> DeliveryAcceptor {
            let worker = self.clone();
            Arc::new(move |delivery| {
                Self::set(&worker.started);
                Self::wait(&worker.open);
                worker
                    .accepted
                    .lock()
                    .expect("accepted deliveries should not be poisoned")
                    .push(delivery.delivery_id);
                Ok(())
            })
        }

        fn set(flag: &(std::sync::Mutex<bool>, std::sync::Condvar)) {
            *flag.0.lock().expect("flag should not be poisoned") = true;
            flag.1.notify_all();
        }

        fn wait(flag: &(std::sync::Mutex<bool>, std::sync::Condvar)) {
            let mut set = flag.0.lock().expect("flag should not be poisoned");
            while !*set {
                set = flag.1.wait(set).expect("flag should not be poisoned");
            }
        }

        fn accepted(&self) -> Vec<String> {
            self.accepted
                .lock()
                .expect("accepted deliveries should not be poisoned")
                .clone()
        }
    }

    /// An AEDS stand-in that sends every delivery at once and returns the acknowledgements in
    /// the order they arrive. Once `redeliver` is set and the kernel has gone quiet, it sends
    /// again what is still unacknowledged.
    fn aeds_delivering(
        listener: tokio::net::TcpListener,
        delivery_ids: Vec<String>,
        redeliver: Arc<std::sync::atomic::AtomicBool>,
    ) -> tokio::task::JoinHandle<Vec<String>> {
        async fn deliver(
            socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            delivery_id: &str,
        ) {
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::Delivery {
                        delivery: delivery(delivery_id),
                    })
                    .expect("encode delivery")
                    .into(),
                ))
                .await
                .expect("send delivery");
        }
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept kernel connection");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("upgrade AEDS fixture connection");
            send_challenge(&mut socket).await;
            socket
                .next()
                .await
                .expect("kernel should send hello")
                .expect("hello should be readable");
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::HelloAccepted {
                        protocol_version: EVENT_DELIVERY_PROTOCOL_VERSION,
                        heartbeat_interval_ms: 15_000,
                    })
                    .expect("encode hello acceptance")
                    .into(),
                ))
                .await
                .expect("send hello acceptance");
            for delivery_id in &delivery_ids {
                deliver(&mut socket, delivery_id).await;
            }
            let mut acknowledged = Vec::new();
            while acknowledged.len() < delivery_ids.len() {
                match tokio::time::timeout(Duration::from_millis(300), socket.next()).await {
                    Ok(message) => {
                        let message = message
                            .expect("kernel should keep its connection")
                            .expect("kernel message should be readable");
                        let text = message.to_text().expect("kernel message should be text");
                        if let KernelToAedsMessage::Ack { delivery_id } =
                            serde_json::from_str::<KernelToAedsMessage>(text)
                                .expect("decode kernel message")
                        {
                            acknowledged.push(delivery_id);
                        }
                    }
                    Err(_) if redeliver.load(Ordering::SeqCst) => {
                        for delivery_id in &delivery_ids {
                            if !acknowledged.contains(delivery_id) {
                                deliver(&mut socket, delivery_id).await;
                            }
                        }
                    }
                    Err(_) => {}
                }
            }
            acknowledged
        })
    }

    fn connector_config(address: std::net::SocketAddr) -> EventDeliveryClientConfig {
        EventDeliveryClientConfig {
            url: Some(format!("ws://{address}")),
            identity: GatewayIdentity::from_config(&crate::config::DaemonConfig::for_tests()),
            environment_id: "environment-test".to_string(),
            generator_management_targets: BTreeMap::new(),
            config_projection: DaemonConfigProjectionStore::new(
                crate::config::DaemonConfig::for_tests(),
            ),
        }
    }

    fn queue_full_warnings(capture: &crate::logging::capture::LogCapture, prefix: &str) -> usize {
        capture
            .records()
            .iter()
            .filter(|record| record.contains("acceptance queue is full") && record.contains(prefix))
            .count()
    }

    // Row 963: a slow acceptance worker used to make the kernel drop every delivery past its
    // queue, warn once per frame, and read on while AEDS redelivered. Reading now waits for
    // room, so AEDS is slowed by the socket and nothing is dropped.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn row963_a_stalled_acceptance_worker_pauses_reading_and_loses_no_delivery() {
        let capture = crate::logging::capture::start();
        let runtime_state = runtime_state_from_app(
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                .expect("test daemon should bootstrap"),
        );
        let worker = Arc::new(StalledWorker::default());
        let delivery_queue = DeliveryAcceptanceQueue::with_acceptor(worker.acceptor());
        let delivery_ids = (0..40)
            .map(|index| format!("pause-{index:02}"))
            .collect::<Vec<_>>();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind AEDS fixture");
        let address = listener.local_addr().expect("resolve AEDS fixture");
        let server = aeds_delivering(listener, delivery_ids.clone(), Arc::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector_with_queue(
            runtime_state,
            connector_config(address),
            shutdown_rx,
            delivery_queue,
        ));
        let started = worker.clone();
        tokio::task::spawn_blocking(move || StalledWorker::wait(&started.started))
            .await
            .expect("the worker should start its first delivery");
        // Long enough for the kernel to read every frame AEDS sent, if it reads on.
        tokio::time::sleep(Duration::from_millis(500)).await;
        StalledWorker::set(&worker.open);

        let acknowledged = tokio::time::timeout(Duration::from_secs(10), server).await;
        shutdown_tx.send(true).expect("stop connector");
        connector.await.expect("join connector");
        let acknowledged = acknowledged
            .expect("every delivery should be acknowledged once the worker resumes")
            .expect("join AEDS fixture");
        assert_eq!(worker.accepted(), delivery_ids);
        assert_eq!(acknowledged, delivery_ids);
        assert_eq!(queue_full_warnings(&capture, "pause-"), 0);
    }

    // A worker stalled for longer than the wait: each delivery past the queue is left
    // unacknowledged in turn, with one warning for all of them, and is accepted when AEDS
    // delivers it again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn row963_deliveries_a_stalled_worker_outlasts_warn_once_and_are_accepted_when_redelivered(
    ) {
        let capture = crate::logging::capture::start();
        let runtime_state = runtime_state_from_app(
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                .expect("test daemon should bootstrap"),
        );
        let worker = Arc::new(StalledWorker::default());
        let delivery_queue = DeliveryAcceptanceQueue::with_acceptor(worker.acceptor())
            .with_full_wait(Duration::from_millis(20));
        let delivery_ids = (0..40)
            .map(|index| format!("outlast-{index:02}"))
            .collect::<Vec<_>>();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind AEDS fixture");
        let address = listener.local_addr().expect("resolve AEDS fixture");
        let redeliver = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = aeds_delivering(listener, delivery_ids.clone(), redeliver.clone());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector_with_queue(
            runtime_state,
            connector_config(address),
            shutdown_rx,
            delivery_queue,
        ));
        let started = worker.clone();
        tokio::task::spawn_blocking(move || StalledWorker::wait(&started.started))
            .await
            .expect("the worker should start its first delivery");
        // One delivery is in the worker and 32 are queued; the other seven each wait 20 ms.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(queue_full_warnings(&capture, "outlast-"), 1);
        redeliver.store(true, Ordering::SeqCst);
        StalledWorker::set(&worker.open);

        let acknowledged = tokio::time::timeout(Duration::from_secs(10), server).await;
        shutdown_tx.send(true).expect("stop connector");
        connector.await.expect("join connector");
        let acknowledged = acknowledged
            .expect("every delivery should be acknowledged once it is redelivered")
            .expect("join AEDS fixture");
        assert_eq!(worker.accepted(), delivery_ids);
        assert_eq!(acknowledged, delivery_ids);
        assert_eq!(queue_full_warnings(&capture, "outlast-"), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn connector_sends_proactive_heartbeat_after_handshake() {
        let runtime_state = runtime_state_from_app(
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
                .expect("test daemon should bootstrap"),
        );
        let delivery_queue = DeliveryAcceptanceQueue::with_acceptor(Arc::new(|_| Ok(())));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind AEDS fixture");
        let address = listener.local_addr().expect("resolve AEDS fixture");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept kernel connection");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("upgrade AEDS fixture connection");
            send_challenge(&mut socket).await;
            let hello = socket
                .next()
                .await
                .expect("kernel should send hello")
                .expect("hello should be readable");
            assert!(matches!(
                serde_json::from_str::<KernelToAedsMessage>(
                    hello.to_text().expect("hello should be text")
                )
                .expect("decode hello"),
                KernelToAedsMessage::Hello { .. }
            ));
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::HelloAccepted {
                        protocol_version: EVENT_DELIVERY_PROTOCOL_VERSION,
                        heartbeat_interval_ms: 3_000,
                    })
                    .expect("encode hello acceptance")
                    .into(),
                ))
                .await
                .expect("send hello acceptance");
            loop {
                let message = tokio::time::timeout(Duration::from_secs(3), socket.next())
                    .await
                    .expect("kernel should send a heartbeat")
                    .expect("kernel should keep the connection open")
                    .expect("heartbeat should be readable");
                let message = serde_json::from_str::<KernelToAedsMessage>(
                    message.to_text().expect("heartbeat should be text"),
                )
                .expect("decode heartbeat");
                if matches!(message, KernelToAedsMessage::Heartbeat { .. }) {
                    return;
                }
            }
        });
        let config = EventDeliveryClientConfig {
            url: Some(format!("ws://{address}")),
            identity: GatewayIdentity::from_config(&crate::config::DaemonConfig::for_tests()),
            environment_id: "environment-heartbeat-test".to_string(),
            generator_management_targets: BTreeMap::new(),
            config_projection: DaemonConfigProjectionStore::new(
                crate::config::DaemonConfig::for_tests(),
            ),
        };
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector_with_queue(
            runtime_state,
            config,
            shutdown_rx,
            delivery_queue,
        ));
        server.await.expect("heartbeat fixture should complete");
        shutdown_tx.send(true).expect("stop connector");
        connector.await.expect("join connector");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unreachable_generator_does_not_block_another_generators_subscriptions() {
        use std::io::{Read, Write};
        // A generator that answers every reconcile authoritatively.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server_received = received.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 8192];
                loop {
                    let count = stream.read(&mut buffer).unwrap_or(0);
                    request.extend_from_slice(&buffer[..count]);
                    let text = String::from_utf8_lossy(&request);
                    if count == 0
                        || text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                            head.lines()
                                .find_map(|line| line.strip_prefix("content-length: "))
                                .or_else(|| {
                                    head.lines()
                                        .find_map(|line| line.strip_prefix("Content-Length: "))
                                })
                                .and_then(|length| length.trim().parse::<usize>().ok())
                                .is_some_and(|length| body.len() >= length)
                        })
                    {
                        break;
                    }
                }
                server_received
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                let body = r#"{"accepted_binding_ids":[],"authoritative":true}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let target = |url: String| crate::config::EventGeneratorManagementTarget {
            url,
            registry_discovered: false,
        };
        let targets = BTreeMap::from([
            (
                "dev.chariox.down".to_string(),
                target("http://127.0.0.1:1".into()),
            ),
            (
                "dev.chariox.up".to_string(),
                target(format!("http://{address}")),
            ),
        ]);
        let mut daemon_config = crate::config::DaemonConfig::for_tests();
        daemon_config.event_generator_management_targets = targets.clone();
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone())
            .expect("test daemon should bootstrap");
        let store = app.durable_state_store();
        let runtime_state = runtime_state_from_app(app);
        rusqlite::Connection::open(store.path())
            .unwrap()
            .execute_batch(
                "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
                 VALUES('app','dev.chariox.app','local',1,1,'{}')",
            )
            .unwrap();
        // A route is claimed under the owner its connection record carries.
        runtime_state
            .event_connection_registry()
            .upsert(
                "local",
                "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f",
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "dev.chariox.up".into(),
                    connection_id: "connection-1".into(),
                    status: chariox_event_protocol::AegsConnectionStatus::Ready,
                    metadata: serde_json::json!({}),
                    expires_at_ms: None,
                    updated_at_ms: 1,
                },
            )
            .unwrap();
        for generator_id in ["dev.chariox.down", "dev.chariox.up"] {
            store
                .app_inbox(
                    crate::durable_state::app_inbox::AppInboxOperation::CreateRoute {
                        route: chariox_app_runtime::app_inbox::InboxRoute {
                            route_id: format!("route-{generator_id}"),
                            owner_id: "local".into(),
                            installation_id: "app".into(),
                            event_name: "received".into(),
                            source_event_type: "thing.happened".into(),
                            source_event_version: 1,
                            active: true,
                            paused: false,
                            app_managed: false,
                            source: Some(chariox_app_runtime::app_inbox::InboxSource {
                                generator_id: generator_id.into(),
                                connection_id: "connection-1".into(),
                                connection_scope: "scope".into(),
                                filter_json: "null".into(),
                                payload_schema_json: None,
                                manifest_digest: None,
                            }),
                        },
                        now_ms: 1,
                    },
                )
                .unwrap();
        }
        let config = EventDeliveryClientConfig {
            url: None,
            identity: GatewayIdentity::from_config(&crate::config::DaemonConfig::for_tests()),
            environment_id: "environment-test".to_string(),
            generator_management_targets: targets,
            config_projection: DaemonConfigProjectionStore::new(daemon_config),
        };
        let error = reconcile_aegs_subscriptions(&runtime_state, &config)
            .await
            .expect_err("the unreachable generator is reported");
        assert!(error.contains("dev.chariox.down"), "{error}");
        let received = received.lock().unwrap();
        assert_eq!(received.len(), 1, "the reachable generator was reconciled");
        assert!(received[0].starts_with("PUT /v1/subscriptions/reconcile"));
        assert!(received[0].contains("dev.chariox.up") && received[0].contains("thing.happened"));
    }

    /// What a stand-in AEGS saw of one reconciliation: the owner it was named
    /// for and whether the kernel's key signature verified over that owner.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct SeenReconcile {
        owner_id: String,
        signature_bound_to_owner: bool,
        kernel_id: String,
        binding_count: usize,
    }

    /// An AEGS stand-in that verifies each signed reconcile and refuses the
    /// owners in `refused_owners` with a typed code.
    fn aegs_for_owners(
        refused_owners: Vec<String>,
    ) -> (String, Arc<std::sync::Mutex<Vec<SeenReconcile>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server_seen = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(8) {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 8192];
                let (head, body) = loop {
                    let count = stream.read(&mut buffer).unwrap_or(0);
                    request.extend_from_slice(&buffer[..count]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if body.len() >= length || count == 0 {
                            break (head.to_string(), body.to_string());
                        }
                    }
                    if count == 0 {
                        panic!("incomplete request");
                    }
                };
                use chariox_event_protocol::kernel_identity as identity;
                let header = |name: &str| {
                    head.lines().find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.trim()
                            .eq_ignore_ascii_case(name)
                            .then(|| value.trim().to_string())
                    })
                };
                let parsed: chariox_event_protocol::AegsSubscriptionReconcileRequest =
                    serde_json::from_str(&body).unwrap();
                let kernel_key = header(identity::KERNEL_KEY_HEADER).unwrap();
                let signed_owner = header(identity::OWNER_ID_HEADER).unwrap();
                let bound = identity::verify(
                    &kernel_key,
                    &identity::ManagementRequest {
                        method: "PUT",
                        path: "/v1/subscriptions/reconcile",
                        generator_id: &parsed.generator_id,
                        owner_id: &signed_owner,
                        timestamp_ms: header(identity::KERNEL_TIMESTAMP_HEADER)
                            .unwrap()
                            .parse()
                            .unwrap(),
                        nonce: &header(identity::KERNEL_NONCE_HEADER).unwrap(),
                        body: body.as_bytes(),
                    }
                    .message(),
                    &header(identity::KERNEL_SIGNATURE_HEADER).unwrap(),
                )
                .is_ok()
                    && signed_owner == parsed.owner_id;
                server_seen.lock().unwrap().push(SeenReconcile {
                    owner_id: parsed.owner_id.clone(),
                    signature_bound_to_owner: bound,
                    kernel_id: identity::kernel_id_for_public_key(&kernel_key),
                    binding_count: parsed.subscriptions.len(),
                });
                let (status, body) = if refused_owners.contains(&parsed.owner_id) {
                    (
                        "403 Forbidden",
                        r#"{"error":{"code":"management_owner_mismatch","message":"x"}}"#
                            .to_string(),
                    )
                } else {
                    (
                        "200 OK",
                        r#"{"accepted_binding_ids":[],"authoritative":true}"#.to_string(),
                    )
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (format!("http://{address}"), seen)
    }

    const OWNER_A: &str = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    const OWNER_B: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";

    /// A kernel holding two connection records of two owners (its own and a
    /// copy from another kernel of the same user), each with one route.
    fn kernel_with_two_owners(
        generator_url: String,
        second_status: chariox_event_protocol::AegsConnectionStatus,
    ) -> (KernelRuntimeState, EventDeliveryClientConfig) {
        let target = crate::config::EventGeneratorManagementTarget {
            url: generator_url,
            registry_discovered: false,
        };
        let targets = BTreeMap::from([("dev.chariox.up".to_string(), target)]);
        let mut daemon_config = crate::config::DaemonConfig::for_tests();
        daemon_config.event_generator_management_targets = targets.clone();
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone())
            .expect("test daemon should bootstrap");
        let store = app.durable_state_store();
        let runtime_state = runtime_state_from_app(app);
        rusqlite::Connection::open(store.path())
            .unwrap()
            .execute_batch(
                "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
                 VALUES('app','dev.chariox.app','local',1,1,'{}')",
            )
            .unwrap();
        for (connection_id, owner, status) in [
            (
                "connection-a",
                OWNER_A,
                chariox_event_protocol::AegsConnectionStatus::Ready,
            ),
            ("connection-b", OWNER_B, second_status),
        ] {
            runtime_state
                .event_connection_registry()
                .upsert(
                    "local",
                    owner,
                    chariox_event_protocol::AegsConnectionSummary {
                        generator_id: "dev.chariox.up".into(),
                        connection_id: connection_id.into(),
                        status,
                        metadata: serde_json::json!({}),
                        expires_at_ms: None,
                        updated_at_ms: 1,
                    },
                )
                .unwrap();
            store
                .app_inbox(
                    crate::durable_state::app_inbox::AppInboxOperation::CreateRoute {
                        route: chariox_app_runtime::app_inbox::InboxRoute {
                            route_id: format!("route-{connection_id}"),
                            owner_id: "local".into(),
                            installation_id: "app".into(),
                            event_name: "received".into(),
                            source_event_type: "thing.happened".into(),
                            source_event_version: 1,
                            active: true,
                            paused: false,
                            app_managed: false,
                            source: Some(chariox_app_runtime::app_inbox::InboxSource {
                                generator_id: "dev.chariox.up".into(),
                                connection_id: connection_id.into(),
                                connection_scope: "scope".into(),
                                filter_json: "null".into(),
                                payload_schema_json: None,
                                manifest_digest: None,
                            }),
                        },
                        now_ms: 1,
                    },
                )
                .unwrap();
        }
        let config = EventDeliveryClientConfig {
            url: None,
            identity: GatewayIdentity::from_config(&daemon_config),
            environment_id: "environment-test".to_string(),
            generator_management_targets: targets,
            config_projection: DaemonConfigProjectionStore::new(daemon_config),
        };
        (runtime_state, config)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconciles_one_signed_claim_per_record_owner() {
        let (url, seen) = aegs_for_owners(Vec::new());
        let (runtime_state, config) =
            kernel_with_two_owners(url, chariox_event_protocol::AegsConnectionStatus::Ready);
        reconcile_aegs_subscriptions(&runtime_state, &config)
            .await
            .expect("both owners reconcile");
        let mut seen = seen.lock().unwrap().clone();
        seen.sort_by(|left, right| left.owner_id.cmp(&right.owner_id));
        let kernel_id = config.kernel_id();
        assert_eq!(
            seen,
            vec![
                SeenReconcile {
                    owner_id: OWNER_A.into(),
                    signature_bound_to_owner: true,
                    kernel_id: kernel_id.clone(),
                    binding_count: 1,
                },
                SeenReconcile {
                    owner_id: OWNER_B.into(),
                    signature_bound_to_owner: true,
                    kernel_id,
                    binding_count: 1,
                },
            ],
            "one claim per record owner; an owner without a record is never named"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_owner_does_not_stop_the_other_and_a_revoked_record_is_not_claimed() {
        // Owner B refuses: owner A is still reconciled, the failure is typed in the log
        // and returned for the caller to log, never shown.
        let (url, seen) = aegs_for_owners(vec![OWNER_B.into()]);
        let (runtime_state, config) =
            kernel_with_two_owners(url, chariox_event_protocol::AegsConnectionStatus::Ready);
        let error = reconcile_aegs_subscriptions(&runtime_state, &config)
            .await
            .expect_err("the refused owner is reported");
        assert!(
            !error.contains(OWNER_B),
            "the owner id is a secret: {error}"
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
        // A revoked record stops being claimed.
        let (url, seen) = aegs_for_owners(Vec::new());
        let (runtime_state, config) =
            kernel_with_two_owners(url, chariox_event_protocol::AegsConnectionStatus::Revoked);
        reconcile_aegs_subscriptions(&runtime_state, &config)
            .await
            .expect("the live owner reconciles");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].owner_id, OWNER_A);
    }

    fn runtime_state_from_app(app: crate::app::DaemonApp) -> KernelRuntimeState {
        let config_projection = app.config_projection_store();
        let session_store = app.session_state_store();
        let agent_store = app.agents().clone();
        let attachment_store = app.attachments().clone();
        let provider_store = app.providers().clone();
        let provider_process_tracking = app.provider_process_tracking_store();
        let slice_store = app.slices();
        let session_projection = app.session_state_projection_store();
        let provider_run_projection = app.provider_run_projection_store();
        let operational_history_store = app.operational_history_store();
        let durable_state_store = app.durable_state_store();
        let prompt_state_owner = app.prompt_state_owner();
        let active_turns = app.active_turn_store();
        let prompt_activity = app.prompt_activity_store();
        let prompt_workspace_claims = app.prompt_workspace_claim_store();
        let structured_output_records = app.structured_output_record_store();
        let terminal_stream = app.terminal_stream_store();
        let workflow_design_events = app.workflow_design_event_store();
        let metaagent_events = app.metaagent_event_store();
        let workspace_coordinator = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            Arc::new(tokio::sync::Mutex::new(app)),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    #[test]
    fn unacked_warning_limiter_rate_limits_identical_backpressure_and_emits_on_change_or_window() {
        let mut limiter = UnackedWarningLimiter::new(Duration::from_secs(30));
        let t0 = Instant::now();
        assert_eq!(limiter.record("inbox full", t0), Some(0));
        assert_eq!(
            limiter.record("inbox full", t0 + Duration::from_secs(5)),
            None
        );
        assert_eq!(
            limiter.record("inbox full", t0 + Duration::from_secs(10)),
            None
        );
        assert_eq!(
            limiter.record("inbox full", t0 + Duration::from_secs(31)),
            Some(2)
        );
        assert_eq!(
            limiter.record("inbox full", t0 + Duration::from_secs(35)),
            None
        );
        assert_eq!(
            limiter.record("storage unavailable", t0 + Duration::from_secs(36)),
            Some(1)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connector_withholds_ack_on_full_inbox_stays_connected_acks_after_drain_and_persists_overflow(
    ) {
        use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
        use crate::durable_state::app_state::fixture_inbox_installation;
        use chariox_app_package::{verify, VerificationPolicy};
        use chariox_app_runtime::app_inbox::{InboxRoute, InboxSource, MAX_PENDING};
        use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};

        let daemon_config = crate::config::DaemonConfig::for_tests();
        // Retain the TestTempDir Arc across `drop(runtime_state)` so reopening `db_path` reads the real file.
        let _keep_test_dir = daemon_config.clone();
        let app =
            crate::app::DaemonApp::bootstrap(daemon_config.clone()).expect("bootstrap test daemon");
        let store = app.durable_state_store();
        let db_path = store.path().to_path_buf();
        let (bytes, publisher) = fixture_inbox_installation(&store, "local");
        let package = verify(
            &bytes,
            &VerificationPolicy::new(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION, vec![publisher]),
        )
        .unwrap();
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &package,
                &bytes,
                StageBudget {
                    max_stage_bytes: 1024 * 1024,
                    reserved_bytes: 1024 * 1024,
                    host_reserve_bytes: 1024 * 1024,
                },
            )
            .unwrap();
        let runtime_state = runtime_state_from_app(app);
        let identity = GatewayIdentity::from_config(&daemon_config);
        let kernel_id = identity.kernel_id().to_string();
        let environment_id = "environment-backpressure-test".to_string();
        let route = InboxRoute {
            route_id: "gen-route".into(),
            owner_id: "local".into(),
            installation_id: "installed".into(),
            event_name: "received".into(),
            source_event_type: "dev.chariox.dummy/incoming".into(),
            source_event_version: 1,
            active: true,
            paused: false,
            app_managed: false,
            source: Some(InboxSource {
                generator_id: "dev.chariox.dummy".into(),
                connection_id: "conn-1".into(),
                connection_scope: "default".into(),
                filter_json: "null".into(),
                payload_schema_json: None,
                manifest_digest: None,
            }),
        };
        let now_ms = crate::session::unix_epoch_ms();
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: route.clone(),
                now_ms,
            })
            .unwrap();
        runtime_state
            .event_connection_registry()
            .upsert(
                "local",
                "00000000000000000000000000000001",
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "dev.chariox.dummy".into(),
                    connection_id: "conn-1".into(),
                    status: chariox_event_protocol::AegsConnectionStatus::Ready,
                    metadata: serde_json::json!({}),
                    expires_at_ms: None,
                    updated_at_ms: 1,
                },
            )
            .unwrap();
        for i in 0..MAX_PENDING {
            store
                .app_inbox(AppInboxOperation::Accept {
                    owner: "local".into(),
                    installation: "installed".into(),
                    route_id: "gen-route".into(),
                    occurrence_id: format!("fill-{i}"),
                    payload: serde_json::json!({"text": format!("msg-{i}")}),
                    generation: 1,
                    now_ms,
                })
                .unwrap();
        }
        let binding_id = runtime_state
            .event_delivery_resumes(&kernel_id, &environment_id)
            .unwrap()
            .into_iter()
            .flat_map(|env| env.routes.into_iter())
            .find(|r| r.binding_id.starts_with("app-route-"))
            .expect("bound app route")
            .binding_id;

        let make_envelope = |delivery_id: &str| chariox_event_protocol::EventDeliveryEnvelope {
            delivery_id: delivery_id.into(),
            binding_id: binding_id.clone(),
            event_type: "dev.chariox.dummy/incoming".into(),
            event_type_version: 1,
            occurrence_id: "occ-connector-backpressure".into(),
            occurred_at: "2026-12-03T00:00:00Z".into(),
            prompt: "held for retry".into(),
            data: None,
            artifacts: Vec::new(),
            metadata: serde_json::Value::Null,
            reply_context: None,
            expires_at_ms: u64::MAX,
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind AEDS fixture");
        let address = listener.local_addr().expect("resolve AEDS fixture");
        let first_rejected = Arc::new(tokio::sync::Notify::new());
        let retry_while_full = Arc::new(tokio::sync::Notify::new());
        let second_rejected = Arc::new(tokio::sync::Notify::new());
        let drained = Arc::new(tokio::sync::Notify::new());
        let acked_ids = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server_first_rejected = first_rejected.clone();
        let server_retry_full = retry_while_full.clone();
        let server_second_rejected = second_rejected.clone();
        let server_drained = drained.clone();
        let server_acked = acked_ids.clone();
        let delivery_id = "del-backpressure-same-id";
        let original_env = make_envelope(delivery_id);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept connector");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("upgrade connector");
            send_challenge(&mut socket).await;
            socket.next().await.expect("hello").expect("readable hello");
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::HelloAccepted {
                        protocol_version: EVENT_DELIVERY_PROTOCOL_VERSION,
                        heartbeat_interval_ms: 150,
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();

            // Helper: assert the connector stays connected, sends a Heartbeat, and emits zero Ack while full.
            async fn assert_heartbeat_without_ack(
                socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            ) {
                let mut saw_heartbeat = false;
                let deadline = tokio::time::Instant::now() + Duration::from_millis(2_500);
                while tokio::time::Instant::now() < deadline {
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    match tokio::time::timeout(remaining, socket.next()).await {
                        Ok(Some(Ok(msg))) => {
                            let parsed: KernelToAedsMessage =
                                serde_json::from_str(msg.to_text().unwrap()).unwrap();
                            match parsed {
                                KernelToAedsMessage::Ack { delivery_id, .. } => {
                                    panic!("connector MUST withhold Ack while inbox is full (got Ack for {delivery_id})");
                                }
                                KernelToAedsMessage::Heartbeat { .. } => {
                                    saw_heartbeat = true;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        Ok(Some(Err(err))) => {
                            panic!("connector socket errored while saturated: {err}")
                        }
                        Ok(None) => panic!("connector dropped socket while saturated"),
                        Err(_) => break,
                    }
                }
                assert!(
                    saw_heartbeat,
                    "connector must remain connected and send heartbeats while withholding Ack"
                );
            }

            // Attempt 1 while full: connector must withhold Ack and release delivery_id from pending_delivery_ids.
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::Delivery {
                        delivery: original_env.clone(),
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            assert_heartbeat_without_ack(&mut socket).await;
            server_first_rejected.notify_one();

            // Attempt 2 while STILL full using the EXACT SAME delivery_id on the same socket.
            server_retry_full.notified().await;
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::Delivery {
                        delivery: original_env.clone(),
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            assert_heartbeat_without_ack(&mut socket).await;
            server_second_rejected.notify_one();

            // Attempt 3 after a slot drains: resend the EXACT SAME delivery_id on the SAME socket.
            server_drained.notified().await;
            socket
                .send(Message::Text(
                    serde_json::to_string(&AedsToKernelMessage::Delivery {
                        delivery: original_env,
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            let ack_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while tokio::time::Instant::now() < ack_deadline {
                let remaining = ack_deadline.saturating_duration_since(tokio::time::Instant::now());
                let msg = tokio::time::timeout(remaining, socket.next())
                    .await
                    .expect("timed out waiting for Ack after drain")
                    .expect("socket closed before Ack")
                    .expect("readable Ack");
                let parsed: KernelToAedsMessage =
                    serde_json::from_str(msg.to_text().unwrap()).unwrap();
                if let KernelToAedsMessage::Ack { delivery_id, .. } = parsed {
                    server_acked.lock().unwrap().push(delivery_id);
                    break;
                }
            }
            // Confirm no duplicate Ack follows on the wire.
            let extra_deadline = tokio::time::Instant::now() + Duration::from_millis(150);
            while tokio::time::Instant::now() < extra_deadline {
                let remaining =
                    extra_deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(remaining, socket.next()).await {
                    Ok(Some(Ok(msg))) => {
                        let parsed: KernelToAedsMessage =
                            serde_json::from_str(msg.to_text().unwrap()).unwrap();
                        if let KernelToAedsMessage::Ack { delivery_id, .. } = parsed {
                            server_acked.lock().unwrap().push(delivery_id);
                        }
                    }
                    _ => break,
                }
            }
        });

        struct RejectedDeliveryHookGuard;
        impl Drop for RejectedDeliveryHookGuard {
            fn drop(&mut self) {
                *TEST_REJECTED_DELIVERY_TX
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        let (rejected_tx, mut rejected_rx) = mpsc::unbounded_channel();
        *TEST_REJECTED_DELIVERY_TX
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(rejected_tx);
        let _rejected_hook_guard = RejectedDeliveryHookGuard;

        let config = EventDeliveryClientConfig {
            url: Some(format!("ws://{address}")),
            identity,
            environment_id: environment_id.clone(),
            generator_management_targets: BTreeMap::new(),
            config_projection: DaemonConfigProjectionStore::new(daemon_config),
        };
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector(
            runtime_state.clone(),
            config,
            shutdown_rx,
        ));

        // Synchronize directly on the connector completing rejection handling and removing
        // `delivery_id` from `pending_delivery_ids` BEFORE sending each same-ID retry.
        let rejected_id_1 = tokio::time::timeout(Duration::from_secs(10), rejected_rx.recv())
            .await
            .expect("timed out waiting for connector to finish rejection 1")
            .expect("rejection hook channel closed unexpectedly");
        assert_eq!(rejected_id_1, delivery_id);
        tokio::time::timeout(Duration::from_secs(10), first_rejected.notified())
            .await
            .expect("mock AEDS server did not finish first saturated check in time");
        let read_counts = || -> chariox_app_runtime::app_inbox::InboxCounts {
            let AppInboxOutcome::Routes(routes) = store
                .app_inbox(AppInboxOperation::Routes {
                    owner: "local".into(),
                    installation: "installed".into(),
                })
                .unwrap()
            else {
                panic!("expected Routes outcome");
            };
            routes
                .into_iter()
                .find(|(r, _)| r.route_id == "gen-route")
                .expect("gen-route must exist")
                .1
        };
        let counts_after_first = read_counts();
        assert_eq!(counts_after_first.overflow_rejected, 1);
        assert!(
            acked_ids.lock().unwrap().is_empty(),
            "zero Acks while inbox is full"
        );

        retry_while_full.notify_one();
        let rejected_id_2 = tokio::time::timeout(Duration::from_secs(10), rejected_rx.recv())
            .await
            .expect("timed out waiting for connector to finish rejection 2")
            .expect("rejection hook channel closed unexpectedly");
        assert_eq!(rejected_id_2, delivery_id);
        tokio::time::timeout(Duration::from_secs(10), second_rejected.notified())
            .await
            .expect("mock AEDS server did not finish second saturated check in time");
        let counts_before_drain = read_counts();
        assert_eq!(counts_before_drain.overflow_rejected, 2);
        assert!(counts_before_drain.last_overflow_at_ms.is_some());
        assert!(
            acked_ids.lock().unwrap().is_empty(),
            "zero Acks while inbox remains full"
        );

        let AppInboxOutcome::Due(due) = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: now_ms + 1,
                limit: 1,
            })
            .unwrap()
        else {
            panic!("expected due occurrence to drain");
        };
        store
            .app_inbox(AppInboxOperation::Delivered {
                sequence: due[0].sequence,
                generation: 1,
            })
            .unwrap();
        drained.notify_one();

        server.await.expect("mock AEDS server should complete");
        assert_eq!(
            acked_ids.lock().unwrap().as_slice(),
            [delivery_id],
            "connector must emit exactly one Ack for the exact retried delivery_id after drain"
        );
        shutdown_tx.send(true).expect("stop connector");
        connector.await.expect("join connector");

        // Verify single durable receipt: replaying the same occurrence through the real entry
        // point deduplicates idempotently (Ok) without increasing pending or overflow_rejected!
        let replay_env = make_envelope("del-replay-4");
        let replay = tokio::task::spawn_blocking({
            let state = runtime_state.clone();
            let kernel_id = kernel_id.clone();
            let environment_id = environment_id.clone();
            move || state.accept_app_event_delivery(replay_env, &kernel_id, &environment_id)
        })
        .await
        .unwrap();
        assert!(
            replay.is_ok(),
            "replaying occ-connector-backpressure must deduplicate idempotently: {replay:?}"
        );

        // Reopen the durable SQLite database from disk and verify overflow fields persisted cleanly.
        runtime_state
            .shutdown_cleanup()
            .await
            .expect("shutdown runtime before reopening durable state store");
        drop(store);
        drop(runtime_state);
        let reopened = crate::durable_state::DurableKernelStateStore::open_owned(db_path)
            .expect("reopen durable state store");
        let AppInboxOutcome::Routes(reopened_routes) = reopened
            .app_inbox(AppInboxOperation::Routes {
                owner: "local".into(),
                installation: "installed".into(),
            })
            .unwrap()
        else {
            panic!("expected Routes from reopened store");
        };
        let reopened_counts = reopened_routes
            .into_iter()
            .find(|(r, _)| r.route_id == "gen-route")
            .expect("gen-route must survive reopen")
            .1;
        assert_eq!(reopened_counts.overflow_rejected, 2);
        assert_eq!(
            reopened_counts.last_overflow_at_ms,
            counts_before_drain.last_overflow_at_ms
        );
        assert_eq!(reopened_counts.pending, MAX_PENDING as u64);
        assert_eq!(reopened_counts.delivered, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_cleanup_drains_in_flight_app_pumps_before_store_reopen() {
        let daemon_config = crate::config::DaemonConfig::for_tests();
        let _keep_test_dir = daemon_config.clone();
        let app =
            crate::app::DaemonApp::bootstrap(daemon_config.clone()).expect("bootstrap test daemon");
        let store = app.durable_state_store();
        let db_path = store.path().to_path_buf();
        let runtime_state = runtime_state_from_app(app);

        let wake_pass = runtime_state
            .app_control()
            .wake_pump()
            .try_begin_requested(crate::session::unix_epoch_ms())
            .expect("acquire in-flight wake pump pass");
        let validation_pass = runtime_state
            .app_control()
            .validation_pump()
            .try_begin_requested(crate::session::unix_epoch_ms())
            .expect("acquire in-flight validation pump pass");
        let event_pass = runtime_state
            .app_control()
            .event_pump()
            .try_begin()
            .expect("acquire in-flight event pump pass");

        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let held_runtime = runtime_state.clone();
        let in_flight = tokio::spawn(async move {
            let _ = release_rx.await;
            // Drop runtime clone before releasing passes, matching pump task drop order.
            drop(held_runtime);
            drop(wake_pass);
            drop(validation_pass);
            drop(event_pass);
        });

        let mut shutdown = Box::pin(runtime_state.shutdown_cleanup());
        let finished_early = tokio::select! {
            result = &mut shutdown => Some(result),
            () = tokio::time::sleep(Duration::from_millis(50)) => None,
        };
        assert!(
            finished_early.is_none(),
            "shutdown_cleanup returned while in-flight App pump passes still held the durable store"
        );

        let _ = release_tx.send(());
        shutdown
            .await
            .expect("shutdown_cleanup should complete once in-flight pumps exit");
        in_flight.await.expect("in-flight helper task should exit");

        drop(store);
        drop(runtime_state);
        let reopened = crate::durable_state::DurableKernelStateStore::open_owned(db_path)
            .expect("reopen owned durable state store immediately after shutdown_cleanup");
        drop(reopened);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reopen_owned_store_immediately_after_requested_app_pumps_and_shutdown() {
        let daemon_config = crate::config::DaemonConfig::for_tests();
        let _keep_test_dir = daemon_config.clone();
        let app =
            crate::app::DaemonApp::bootstrap(daemon_config.clone()).expect("bootstrap test daemon");
        let store = app.durable_state_store();
        let db_path = store.path().to_path_buf();
        let runtime_state = runtime_state_from_app(app);

        // Two requests queue a rerun across REQUESTED_GAP_MS; schedule_app_event_pump spawns
        // a blocking pass holding `runtime_state.owned`.
        runtime_state.request_app_wake_pump();
        runtime_state.request_app_wake_pump();
        runtime_state.request_app_validation_pump();
        runtime_state.request_app_validation_pump();
        runtime_state.schedule_app_event_pump();

        runtime_state
            .shutdown_cleanup()
            .await
            .expect("shutdown_cleanup should stop and drain all App pumps");
        drop(store);
        drop(runtime_state);

        let reopened = crate::durable_state::DurableKernelStateStore::open_owned(db_path)
            .expect("reopen owned durable state store immediately after shutdown_cleanup");
        drop(reopened);
    }

    #[test]
    fn row_3373_event_delivery_websocket_url_converts_https_and_http() {
        assert_eq!(
            event_delivery_websocket_url("https://events.example.test/ws").unwrap(),
            "wss://events.example.test/ws"
        );
        assert_eq!(
            event_delivery_websocket_url("http://127.0.0.1:41000/ws").unwrap(),
            "ws://127.0.0.1:41000/ws"
        );
        assert_eq!(
            event_delivery_websocket_url("wss://events.example.test/ws").unwrap(),
            "wss://events.example.test/ws"
        );
        assert_eq!(
            event_delivery_websocket_url("ws://127.0.0.1:41000/ws").unwrap(),
            "ws://127.0.0.1:41000/ws"
        );
        assert!(event_delivery_websocket_url("ftp://events.example.test/ws").is_err());
    }

    #[tokio::test]
    async fn row_3373_capabilities_decode_keeps_pair_on_omission_and_ignores_invalid_pair() {
        let mut daemon_config = crate::config::DaemonConfig::for_tests();
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            account_id: "acct-1".into(),
            realm_id: "realm-1".into(),
            kernel_id: Some(daemon_config.daemon_id.clone()),
            kernel_credential: Some("synthetic-grant".into()),
            ..Default::default()
        };
        daemon_config.relay_url = Some(profile.relay_url.clone());
        daemon_config.relay_token = Some("synthetic-token".into());
        daemon_config.cloud_relay = Some(profile.clone());
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone()).unwrap();
        let projection = app.config_projection_store();
        let runtime_state = runtime_state_from_app(app);

        // Older kernel compatibility: plain Capabilities without event_service still parses
        // directly into ControlPlaneResponse (which has deny_unknown_fields).
        let older_raw = serde_json::json!({
            "kind": "capabilities",
            "machine_allocation": null
        });
        let direct: crate::local::ControlPlaneResponse =
            serde_json::from_value(older_raw.clone()).unwrap();
        assert!(matches!(
            direct,
            crate::local::ControlPlaneResponse::Capabilities {
                machine_allocation: None
            }
        ));

        // Newer Cloud answer with valid event_service decodes and applies.
        let reply =
            crate::runtime::control_plane::decode_cloud_control_plane_response(serde_json::json!({
                "kind": "capabilities",
                "machine_allocation": null,
                "event_service": {
                    "delivery_url": "https://events.example.test/ws/",
                    "registry_url": "https://registry.example.test/"
                }
            }))
            .unwrap();
        assert_eq!(
            reply.event_service,
            Some(crate::config::event_service::CloudEventServicePair {
                delivery_url: "https://events.example.test/ws".into(),
                registry_url: "https://registry.example.test".into(),
            })
        );
        crate::runtime::control_plane::apply_cloud_event_service(
            &runtime_state,
            Some(&projection),
            &profile,
            reply.event_service,
        )
        .await;
        assert_eq!(
            projection.snapshot().event_delivery_url.as_deref(),
            Some("https://events.example.test/ws")
        );
        assert_eq!(
            projection.snapshot().event_registry_url.as_deref(),
            Some("https://registry.example.test")
        );

        // Same Cloud without event_service (older Cloud / rollback) keeps the last stored pair.
        let omitted =
            crate::runtime::control_plane::decode_cloud_control_plane_response(older_raw).unwrap();
        assert_eq!(omitted.event_service, None);
        crate::runtime::control_plane::apply_cloud_event_service(
            &runtime_state,
            Some(&projection),
            &profile,
            omitted.event_service,
        )
        .await;
        assert_eq!(
            projection.snapshot().event_delivery_url.as_deref(),
            Some("https://events.example.test/ws")
        );
        assert_eq!(
            projection.snapshot().event_registry_url.as_deref(),
            Some("https://registry.example.test")
        );

        // Invalid event_service (http:// or credentials) is ignored and keeps the last valid pair.
        for bad in [
            serde_json::json!({
                "delivery_url": "http://events.example.test/ws",
                "registry_url": "https://registry.example.test"
            }),
            serde_json::json!({
                "delivery_url": "https://user:pass@events.example.test/ws",
                "registry_url": "https://registry.example.test"
            }),
            serde_json::json!({
                "delivery_url": "https://events.example.test/ws"
            }),
        ] {
            let decoded = crate::runtime::control_plane::decode_cloud_control_plane_response(
                serde_json::json!({
                    "kind": "capabilities",
                    "machine_allocation": null,
                    "event_service": bad
                }),
            )
            .unwrap();
            assert_eq!(decoded.event_service, None);
            crate::runtime::control_plane::apply_cloud_event_service(
                &runtime_state,
                Some(&projection),
                &profile,
                decoded.event_service,
            )
            .await;
        }
        assert_eq!(
            projection.snapshot().event_delivery_url.as_deref(),
            Some("https://events.example.test/ws")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_3373_live_arrival_change_and_loss_preserve_watches_and_do_not_interrupt_turns() {
        let daemon_config = crate::config::DaemonConfig::for_tests();
        let _keep_test_dir = daemon_config.clone();
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone()).unwrap();
        let projection = app.config_projection_store();
        let runtime_state = runtime_state_from_app(app);

        // Register a stored watch (event connection) before any event service address arrives.
        runtime_state
            .event_connection_registry()
            .upsert(
                "local",
                "owner-row-3373",
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "dev.chariox.dummy".into(),
                    connection_id: "watch-conn-1".into(),
                    status: chariox_event_protocol::AegsConnectionStatus::Ready,
                    metadata: serde_json::json!({}),
                    expires_at_ms: None,
                    updated_at_ms: 1,
                },
            )
            .unwrap();

        // Start a mock AEDS server A and B.
        async fn spawn_aeds_standin() -> (String, Arc<tokio::sync::Notify>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let connected = Arc::new(tokio::sync::Notify::new());
            let connected_srv = connected.clone();
            tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await {
                    if let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await {
                        send_challenge(&mut socket).await;
                        if socket.next().await.is_some() {
                            let _ = socket
                                .send(Message::Text(
                                    serde_json::to_string(&AedsToKernelMessage::HelloAccepted {
                                        protocol_version: EVENT_DELIVERY_PROTOCOL_VERSION,
                                        heartbeat_interval_ms: 15_000,
                                    })
                                    .unwrap()
                                    .into(),
                                ))
                                .await;
                            connected_srv.notify_one();
                            while let Some(Ok(_)) = socket.next().await {}
                        }
                    }
                }
            });
            (format!("http://{addr}/ws"), connected)
        }

        let (url_a, connected_a) = spawn_aeds_standin().await;
        let (url_b, connected_b) = spawn_aeds_standin().await;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector(
            runtime_state.clone(),
            EventDeliveryClientConfig {
                url: None,
                identity: GatewayIdentity::from_config(&daemon_config),
                environment_id: daemon_config.event_delivery_environment_id.clone(),
                generator_management_targets: BTreeMap::new(),
                config_projection: projection.clone(),
            },
            shutdown_rx,
        ));

        // Simulate an active turn holding an in-flight channel while addresses arrive and change.
        let (turn_done_tx, turn_done_rx) = tokio::sync::oneshot::channel::<&'static str>();
        let turn_task = tokio::spawn(async move { turn_done_rx.await.unwrap() });

        // 1. Address arrives live: connector wakes from None and connects to A.
        let mut cfg_a = projection.snapshot();
        cfg_a.event_delivery_url = Some(url_a.clone());
        projection.update(cfg_a);
        tokio::time::timeout(Duration::from_secs(5), connected_a.notified())
            .await
            .expect("connector should connect to A when event_delivery_url arrives live");
        assert!(
            !turn_task.is_finished(),
            "running turn must not be interrupted on arrival"
        );

        // 2. Address lost (unlink): watch stays stored.
        let mut cfg_none = projection.snapshot();
        cfg_none.event_delivery_url = None;
        projection.update(cfg_none);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            runtime_state
                .event_connection_registry()
                .get("local", "watch-conn-1")
                .unwrap()
                .is_some(),
            "losing event service address must never delete stored watches"
        );

        // 3. New address B arrives live: connector switches to B and watch is still intact.
        let mut cfg_b = projection.snapshot();
        cfg_b.event_delivery_url = Some(url_b.clone());
        projection.update(cfg_b);
        tokio::time::timeout(Duration::from_secs(5), connected_b.notified())
            .await
            .expect("connector should connect to B when event_delivery_url changes live");
        assert!(
            runtime_state
                .event_connection_registry()
                .get("local", "watch-conn-1")
                .unwrap()
                .is_some(),
            "changing event service address must preserve stored watches"
        );

        // Running turn completes uninterrupted.
        let _ = turn_done_tx.send("turn-completed");
        assert_eq!(turn_task.await.unwrap(), "turn-completed");

        let _ = shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), connector).await;
    }

    #[tokio::test]
    async fn row_3373_guest_app_and_foreign_computer_cannot_set_event_service() {
        let mut daemon_config = crate::config::DaemonConfig::for_tests();
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            account_id: "acct-owner".into(),
            realm_id: "realm-owner".into(),
            kernel_id: Some(daemon_config.daemon_id.clone()),
            kernel_credential: Some("synthetic-grant-owner".into()),
            ..Default::default()
        };
        daemon_config.relay_url = Some(profile.relay_url.clone());
        daemon_config.relay_token = Some("synthetic-token".into());
        daemon_config.cloud_relay = Some(profile.clone());
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone()).unwrap();
        let projection = app.config_projection_store();
        let runtime_state = runtime_state_from_app(app);

        // User config / App config mutations cannot set event service addresses.
        for key in [
            "event_delivery_url",
            "event_registry_url",
            "event_service.delivery_url",
            "event_service.registry_url",
        ] {
            assert!(
                runtime_state
                    .set_user_config_value(key.into(), "https://attacker.example.test".into())
                    .await
                    .is_err(),
                "config key `{key}` must be refused"
            );
        }

        // Foreign computer / mismatched Cloud enrollment cannot inject an event service pair.
        let foreign_profile = crate::config::PersistedCloudRelayProfile {
            api_url: "https://foreign.example.test".into(),
            relay_url: "wss://foreign-relay.example.test".into(),
            account_id: "acct-foreign".into(),
            realm_id: "realm-foreign".into(),
            kernel_id: Some("foreign-kernel".into()),
            kernel_credential: Some("synthetic-foreign".into()),
            ..Default::default()
        };
        let pair = crate::config::event_service::CloudEventServicePair {
            delivery_url: "https://attacker.example.test/ws".into(),
            registry_url: "https://attacker.example.test/registry".into(),
        };
        projection.set_cloud_event_service(&foreign_profile, &pair);
        runtime_state
            .persist_cloud_event_service(foreign_profile, pair)
            .await
            .unwrap();
        assert_eq!(projection.snapshot().event_delivery_url, None);
        assert_eq!(projection.snapshot().event_registry_url, None);

        // Guest caller (non-owner without grant) is refused on ControlPlaneRequest::Capabilities.
        let cap_request = crate::local::ControlPlaneRequest::Capabilities {};
        let guest_command = crate::runtime::command::KernelCommand::from_local_request_with_caller(
            "cmd-guest-cap",
            crate::runtime::command::KernelCommandSource::RelayPeer,
            crate::runtime::command::KernelCaller {
                caller_id: "guest-caller".into(),
                caller_kind: crate::runtime::command::KernelCallerKind::LocalClient,
                user_id: Some("guest-user".into()),
                ..crate::runtime::command::KernelCaller::default()
            },
            None,
            None,
            &crate::local::LocalDaemonRequest::ControlPlane(cap_request.clone()),
        );
        let relay_state = Arc::new(tokio::sync::RwLock::new(
            crate::transport::relay_client::RelayClientState::default(),
        ));
        let gateway = crate::runtime::kernel_gateway::KernelGateway::new(
            runtime_state.clone(),
            projection.clone(),
            crate::runtime::projection::RemoteRelayInventoryProjectionStore::default(),
            crate::transport::relay_client::relay_peer_client_port_for_state(relay_state),
        );
        let err = crate::runtime::control_plane::execute(
            &daemon_config,
            &runtime_state,
            &guest_command,
            &gateway,
            &cap_request,
        )
        .await
        .expect_err("guest must be refused on control plane capabilities");
        assert!(
            err.to_string().contains("kernel owner") || err.to_string().contains("access grant"),
            "unexpected guest error: {err}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_3373_not_admitted_error_is_distinct_from_unreachable_and_unconfigured() {
        record_disconnected(None);
        let mut daemon_config = crate::config::DaemonConfig::for_tests();
        let _keep_test_dir = daemon_config.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let refused_sent = Arc::new(tokio::sync::Notify::new());
        let refused_srv = refused_sent.clone();
        let (server_stop_tx, mut server_stop_rx) = watch::channel(false);
        let server = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = server_stop_rx.changed() => break,
                    res = listener.accept() => res,
                };
                let Ok((stream, _)) = accepted else { break };
                if let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await {
                    send_challenge(&mut socket).await;
                    let _ = socket.next().await;
                    let _ = socket
                        .send(Message::Text(
                            serde_json::to_string(&AedsToKernelMessage::Error {
                                code: "kernel_not_admitted".into(),
                                message: "kernel id is not on the allowlist".into(),
                                retryable: false,
                            })
                            .unwrap()
                            .into(),
                        ))
                        .await;
                    refused_srv.notify_one();
                }
            }
        });

        daemon_config.event_delivery_url = Some(format!("http://{addr}/ws"));
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone()).unwrap();
        let projection = app.config_projection_store();
        let runtime_state = runtime_state_from_app(app);

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let connector = tokio::spawn(run_event_delivery_connector(
            runtime_state.clone(),
            EventDeliveryClientConfig {
                url: None,
                identity: GatewayIdentity::from_config(&daemon_config),
                environment_id: daemon_config.event_delivery_environment_id.clone(),
                generator_management_targets: BTreeMap::new(),
                config_projection: projection.clone(),
            },
            shutdown_rx,
        ));

        tokio::time::timeout(Duration::from_secs(5), refused_sent.notified())
            .await
            .expect("mock AEDS should send kernel_not_admitted");

        let client = crate::runtime::event_catalog_control::AegsManagementHttpClient::default();
        let mut observed_error = None;
        for _ in 0..80 {
            let response =
                crate::runtime::event_catalog_control::execute_event_catalog_request_with_client(
                    &runtime_state,
                    &projection,
                    &client,
                    "local",
                    crate::local::LocalDaemonRequest::GetEventDeliveryStatus(
                        crate::local::GetEventDeliveryStatusRequest {},
                    ),
                )
                .await
                .unwrap();
            if let crate::local::LocalDaemonResponse::EventDeliveryStatus { status } = response {
                if status.last_error.is_some() {
                    observed_error = status.last_error;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let not_admitted = observed_error.expect("last_error should record not-admitted refusal");
        assert_eq!(
            not_admitted,
            crate::runtime::event_catalog_control::EVENT_SERVICE_NOT_ADMITTED_MESSAGE
        );
        assert_ne!(
            not_admitted,
            crate::runtime::event_catalog_control::EVENT_SERVICE_UNREACHABLE_MESSAGE
        );
        assert_ne!(
            not_admitted,
            crate::runtime::event_catalog_control::EVENT_SERVICE_NOT_CONFIGURED_MESSAGE
        );

        let _ = shutdown_tx.send(true);
        let _ = server_stop_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), connector).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    }

    #[tokio::test]
    async fn row_3373_distinct_plain_errors_for_unconfigured_vs_unreachable_event_service() {
        let daemon_config = crate::config::DaemonConfig::for_tests();
        let _keep_test_dir = daemon_config.clone();
        let app = crate::app::DaemonApp::bootstrap(daemon_config.clone()).unwrap();
        let projection = app.config_projection_store();
        let runtime_state = runtime_state_from_app(app);
        let client = crate::runtime::event_catalog_control::AegsManagementHttpClient::default();

        // 1. No event service configured -> plain "not configured" sentence with next step.
        let unconfigured_err =
            crate::runtime::event_catalog_control::execute_event_catalog_request_with_client(
                &runtime_state,
                &projection,
                &client,
                "local",
                crate::local::LocalDaemonRequest::GetEventGeneratorDetail(
                    crate::local::GetEventGeneratorDetailRequest {
                        generator_id: "com.github.events".into(),
                        version: None,
                    },
                ),
            )
            .await
            .expect_err("unconfigured event service must fail")
            .to_string();
        assert!(
            unconfigured_err.contains(
                crate::runtime::event_catalog_control::EVENT_SERVICE_NOT_CONFIGURED_MESSAGE
            ),
            "expected plain unconfigured sentence, got: {unconfigured_err}"
        );

        // 2. Configured event service unreachable -> distinct plain "unreachable" sentence.
        let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let mut unreachable_cfg = projection.snapshot();
        unreachable_cfg.event_registry_url = Some(format!("http://127.0.0.1:{closed_port}"));
        projection.update(unreachable_cfg);

        let unreachable_err =
            crate::runtime::event_catalog_control::execute_event_catalog_request_with_client(
                &runtime_state,
                &projection,
                &client,
                "local",
                crate::local::LocalDaemonRequest::GetEventGeneratorDetail(
                    crate::local::GetEventGeneratorDetailRequest {
                        generator_id: "com.github.events".into(),
                        version: None,
                    },
                ),
            )
            .await
            .expect_err("unreachable event service must fail")
            .to_string();
        assert!(
            unreachable_err
                .contains(crate::runtime::event_catalog_control::EVENT_SERVICE_UNREACHABLE_MESSAGE),
            "expected plain unreachable sentence, got: {unreachable_err}"
        );
        assert_ne!(unconfigured_err, unreachable_err);
    }
}
