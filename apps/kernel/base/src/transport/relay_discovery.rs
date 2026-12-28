use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[cfg(any(test, feature = "test-support"))]
use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    net::SocketAddr,
    sync::{Mutex, OnceLock},
};

use futures_util::{SinkExt, StreamExt};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use chariox_relay::protocol::{
    RelayEnvelope, RelayKernelPresence, RelayMachinePresence, RelayMetadataQuery,
};

use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::transport::relay_ports::RelayMetadataPort;

mod credentials;
pub use credentials::{metadata_discovery_config, with_metadata_token};
pub mod authorization;
mod backoff;
mod cache;
mod inventory_batches;

static RELAY_METADATA_REQUEST_COUNTER: AtomicU64 = AtomicU64::new(0);
const RELAY_METADATA_ATTEMPTS: usize = 3;
const RELAY_METADATA_RETRY_BASE_DELAY_MS: u64 = 250;
const RELAY_METADATA_CLOSE_TIMEOUT: Duration = Duration::from_millis(250);

#[cfg(any(test, feature = "test-support"))]
const MAX_RELAY_DISCOVERY_TEST_TRACE_EVENTS: usize = 4096;

#[cfg(any(test, feature = "test-support"))]
static NEXT_RELAY_DISCOVERY_TEST_CALL_ID: AtomicU64 = AtomicU64::new(1);
#[cfg(any(test, feature = "test-support"))]
static NEXT_RELAY_DISCOVERY_TEST_ATTEMPT_ID: AtomicU64 = AtomicU64::new(1);
#[cfg(any(test, feature = "test-support"))]
static NEXT_RELAY_DISCOVERY_TEST_TRACE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-support"))]
static RELAY_DISCOVERY_TEST_TRACE_EVENTS: OnceLock<Mutex<VecDeque<RelayDiscoveryTestTraceEvent>>> =
    OnceLock::new();

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RelayDiscoveryTestTraceIdentity {
    relay_endpoint_hash: u64,
    peer_call_id: u64,
    attempt_id: u64,
    attempt_number: usize,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug)]
struct RelayDiscoveryTestTraceEvent {
    sequence: u64,
    identity: RelayDiscoveryTestTraceIdentity,
    stage: &'static str,
    local_addr: Option<SocketAddr>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug)]
pub struct RelayDiscoveryTestTraceCheckpoint {
    relay_endpoint_hash: u64,
    sequence: u64,
}

#[cfg(any(test, feature = "test-support"))]
pub struct TemporaryPeerTestTrace {
    identity: RelayDiscoveryTestTraceIdentity,
    drop_stage: Option<&'static str>,
    local_addr: Option<SocketAddr>,
}

#[cfg(any(test, feature = "test-support"))]
impl TemporaryPeerTestTrace {
    pub fn new(relay_url: Option<&str>) -> Self {
        let identity = RelayDiscoveryTestTraceIdentity {
            relay_endpoint_hash: relay_url.map(relay_endpoint_hash).unwrap_or_default(),
            peer_call_id: NEXT_RELAY_DISCOVERY_TEST_CALL_ID.fetch_add(1, Ordering::Relaxed),
            attempt_id: 0,
            attempt_number: 0,
        };
        let mut trace = Self::scope(identity, "temporary_peer_future_dropped");
        trace.record("temporary_peer_call_started", None);
        trace
    }

    fn attempt(identity: RelayDiscoveryTestTraceIdentity) -> Self {
        let mut trace = Self::scope(identity, "discovery_future_dropped");
        trace.record("discovery_attempt_started", None);
        trace
    }

    fn socket(identity: RelayDiscoveryTestTraceIdentity) -> Self {
        Self::scope(identity, "discovery_socket_dropped")
    }

    fn scope(identity: RelayDiscoveryTestTraceIdentity, drop_stage: &'static str) -> Self {
        Self {
            identity,
            drop_stage: Some(drop_stage),
            local_addr: None,
        }
    }

    fn set_local_addr(&mut self, local_addr: Option<SocketAddr>) {
        self.local_addr = local_addr;
    }

    pub fn finish(&mut self, stage: &'static str) {
        self.record(stage, None);
        self.drop_stage = None;
    }

    pub fn peer_call_id(&self) -> u64 {
        self.identity.peer_call_id
    }

    pub fn record(&mut self, stage: &'static str, local_addr: Option<SocketAddr>) {
        record_relay_discovery_test_trace(self.identity, stage, local_addr);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for TemporaryPeerTestTrace {
    fn drop(&mut self) {
        if let Some(stage) = self.drop_stage {
            if stage != "discovery_socket_dropped" || self.local_addr.is_some() {
                record_relay_discovery_test_trace(self.identity, stage, self.local_addr);
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn relay_discovery_test_trace_checkpoint(relay_url: &str) -> RelayDiscoveryTestTraceCheckpoint {
    let events = RELAY_DISCOVERY_TEST_TRACE_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()));
    let _events = events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    RelayDiscoveryTestTraceCheckpoint {
        relay_endpoint_hash: relay_endpoint_hash(relay_url),
        sequence: NEXT_RELAY_DISCOVERY_TEST_TRACE_SEQUENCE.load(Ordering::Relaxed),
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn take_relay_discovery_test_trace(
    checkpoint: RelayDiscoveryTestTraceCheckpoint,
    accepted_peer: Option<SocketAddr>,
) -> String {
    let events = RELAY_DISCOVERY_TEST_TRACE_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut events = events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let accepted_attempts = events
        .iter()
        .filter(|event| {
            event.identity.relay_endpoint_hash == checkpoint.relay_endpoint_hash
                && accepted_peer.is_some_and(|peer| event.local_addr == Some(peer))
        })
        .map(|event| event.identity)
        .collect::<Vec<_>>();
    let prior_non_success_attempts = events
        .iter()
        .filter(|event| {
            event.identity.relay_endpoint_hash == checkpoint.relay_endpoint_hash
                && event.identity.attempt_id != 0
                && event.sequence < checkpoint.sequence
                && event.stage == "discovery_connect_started"
        })
        .map(|event| event.identity)
        .filter(|identity| {
            !events.iter().any(|event| {
                event.identity == *identity && event.stage == "discovery_attempt_returned_ok"
            })
        })
        .collect::<Vec<_>>();
    let relevant_attempts = accepted_attempts
        .iter()
        .chain(prior_non_success_attempts.iter())
        .copied()
        .collect::<Vec<_>>();
    let selected = events
        .iter()
        .filter(|event| {
            event.identity.relay_endpoint_hash == checkpoint.relay_endpoint_hash
                && (relevant_attempts.contains(&event.identity)
                    || event.sequence >= checkpoint.sequence)
        })
        .copied()
        .collect::<Vec<_>>();
    let mut rendered = selected
        .iter()
        .map(|event| {
            let origin = if event.sequence < checkpoint.sequence {
                "before-checkpoint"
            } else {
                "after-checkpoint"
            };
            format!(
                "seq={},origin={origin},call={},attempt_number={},attempt_id={},stage={},local={:?}",
                event.sequence,
                event.identity.peer_call_id,
                event.identity.attempt_number,
                event.identity.attempt_id,
                event.stage,
                event.local_addr,
            )
        })
        .collect::<Vec<_>>();
    if rendered.len() > 64 {
        let excess = rendered.len() - 64;
        rendered.drain(..excess);
    }
    events.retain(|event| {
        !(event.identity.relay_endpoint_hash == checkpoint.relay_endpoint_hash
            && (relevant_attempts.contains(&event.identity)
                || event.sequence >= checkpoint.sequence))
    });
    let correlation = if accepted_attempts.is_empty() {
        "accepted socket did not match a client-local address"
    } else {
        "accepted socket matched client-local address"
    };
    format!(
        "checkpoint_seq={},accepted_peer={accepted_peer:?},correlation={correlation},events=[{}]",
        checkpoint.sequence,
        rendered.join(";"),
    )
}

#[cfg(any(test, feature = "test-support"))]
pub fn relay_discovery_test_local_addr(
    socket: &tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Option<SocketAddr> {
    match socket.get_ref() {
        tokio_tungstenite::MaybeTlsStream::Plain(stream) => stream.local_addr().ok(),
        _ => None,
    }
}

#[cfg(any(test, feature = "test-support"))]
fn relay_endpoint_hash(relay_url: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    relay_url.hash(&mut hasher);
    hasher.finish()
}

#[cfg(any(test, feature = "test-support"))]
fn record_relay_discovery_test_trace(
    identity: RelayDiscoveryTestTraceIdentity,
    stage: &'static str,
    local_addr: Option<SocketAddr>,
) {
    let events = RELAY_DISCOVERY_TEST_TRACE_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut events = events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if events.len() == MAX_RELAY_DISCOVERY_TEST_TRACE_EVENTS {
        events.pop_front();
    }
    events.push_back(RelayDiscoveryTestTraceEvent {
        sequence: NEXT_RELAY_DISCOVERY_TEST_TRACE_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        identity,
        stage,
        local_addr,
    });
}

pub async fn list_live_machines(
    config: &DaemonConfig,
) -> Result<Vec<RelayMachinePresence>, DaemonError> {
    list_live_machines_over(config, None).await
}

/// `list_live_machines` over the connection `main` holds, when it holds one.
pub async fn list_live_machines_over(
    config: &DaemonConfig,
    main: Option<&dyn RelayMetadataPort>,
) -> Result<Vec<RelayMachinePresence>, DaemonError> {
    let response = query_relay(config, main, RelayMetadataQuery::ListLiveMachines).await?;
    match response {
        RelayEnvelope::ClientMetadataResponse {
            machines: Some(machines),
            error: None,
            ..
        } => Ok(machines),
        RelayEnvelope::ClientMetadataResponse {
            error: Some(error), ..
        } => Err(DaemonError::LocalTransport {
            operation: "list_remote_machines",
            message: error.message,
        }),
        other => Err(DaemonError::LocalTransport {
            operation: "list_remote_machines",
            message: format!("unexpected relay response: {other:?}"),
        }),
    }
}

pub async fn list_live_kernels_for_machine(
    config: &DaemonConfig,
    machine_ref: &str,
) -> Result<Vec<RelayKernelPresence>, DaemonError> {
    list_live_kernels_for_machine_over(config, None, machine_ref).await
}

/// `list_live_kernels_for_machine` over the connection `main` holds, when it holds one.
pub async fn list_live_kernels_for_machine_over(
    config: &DaemonConfig,
    main: Option<&dyn RelayMetadataPort>,
    machine_ref: &str,
) -> Result<Vec<RelayKernelPresence>, DaemonError> {
    let response = query_relay(
        config,
        main,
        RelayMetadataQuery::ListLiveKernelsForMachine {
            machine_ref: machine_ref.to_string(),
        },
    )
    .await?;
    match response {
        RelayEnvelope::ClientMetadataResponse {
            kernels: Some(kernels),
            error: None,
            ..
        } => Ok(kernels),
        RelayEnvelope::ClientMetadataResponse {
            error: Some(error), ..
        } => Err(DaemonError::LocalTransport {
            operation: "list_remote_machine_kernels",
            message: error.message,
        }),
        other => Err(DaemonError::LocalTransport {
            operation: "list_remote_machine_kernels",
            message: format!("unexpected relay response: {other:?}"),
        }),
    }
}

/// What a name given by an agent or a person names.
pub enum NamedPeer {
    Kernel(Box<RelayKernelPresence>),
    /// The live kernels of the machine of that name; none if there is no such machine now.
    Machine(Vec<RelayKernelPresence>),
}

/// The kernel `named` names or, if there is none, the kernels of the machine of that name.
///
/// Cloud's list is asked a bounded number of times, so both looks can have used a list from
/// before this call: a machine that connected since is not in it. If both found nothing, `wait`
/// has this wait until the list may be asked for again, at most the 5 s it is kept, and look once
/// more.
pub async fn find_kernel_or_machine(
    config: &DaemonConfig,
    named: &str,
    wait: bool,
) -> Result<NamedPeer, DaemonError> {
    let since = tokio::time::Instant::now();
    let mut again = false;
    loop {
        match get_live_kernel(config, named).await {
            Ok(kernel) => return Ok(NamedPeer::Kernel(Box::new(kernel))),
            Err(error @ DaemonError::CloudDiscoveryLimited { .. }) => return Err(error),
            Err(_) => {}
        }
        let looked = tokio::time::Instant::now();
        let kernels = list_live_kernels_for_machine(config, named).await?;
        if !kernels.is_empty()
            || again
            || !wait
            || !authorization::wait_for_newer_list(config, named, since, looked).await
        {
            return Ok(NamedPeer::Machine(kernels));
        }
        again = true;
    }
}

pub async fn get_live_kernel(
    config: &DaemonConfig,
    kernel_ref: &str,
) -> Result<RelayKernelPresence, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    {
        let peer_call_id = crate::is_test_harness()
            .then(|| NEXT_RELAY_DISCOVERY_TEST_CALL_ID.fetch_add(1, Ordering::Relaxed));
        return get_live_kernel_inner(config, kernel_ref, peer_call_id).await;
    }
    #[cfg(not(any(test, feature = "test-support")))]
    get_live_kernel_inner(config, kernel_ref).await
}

#[cfg(any(test, feature = "test-support"))]
pub async fn get_live_kernel_for_temporary_peer_test_call(
    config: &DaemonConfig,
    kernel_ref: &str,
    peer_call_id: u64,
) -> Result<RelayKernelPresence, DaemonError> {
    get_live_kernel_inner(config, kernel_ref, Some(peer_call_id)).await
}

async fn get_live_kernel_inner(
    config: &DaemonConfig,
    kernel_ref: &str,
    #[cfg(any(test, feature = "test-support"))] peer_call_id: Option<u64>,
) -> Result<RelayKernelPresence, DaemonError> {
    let relay = backoff_key(config);
    admit_or_back_off(&relay)?;
    #[cfg(any(test, feature = "test-support"))]
    let result = get_live_kernel_attempts(config, kernel_ref, peer_call_id).await;
    #[cfg(not(any(test, feature = "test-support")))]
    let result = get_live_kernel_attempts(config, kernel_ref).await;
    record_dial_outcome(&relay, &result);
    result
}

async fn get_live_kernel_attempts(
    config: &DaemonConfig,
    kernel_ref: &str,
    #[cfg(any(test, feature = "test-support"))] peer_call_id: Option<u64>,
) -> Result<RelayKernelPresence, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let peer_call_id = peer_call_id.or_else(|| {
        crate::is_test_harness()
            .then(|| NEXT_RELAY_DISCOVERY_TEST_CALL_ID.fetch_add(1, Ordering::Relaxed))
    });
    let began = tokio::time::Instant::now();
    let mut last_error = None;
    for attempt in 0..RELAY_METADATA_ATTEMPTS {
        let asked = tokio::time::Instant::now();
        #[cfg(any(test, feature = "test-support"))]
        let result = if let Some(peer_call_id) = peer_call_id {
            let identity = RelayDiscoveryTestTraceIdentity {
                relay_endpoint_hash: config
                    .relay_url
                    .as_deref()
                    .map(relay_endpoint_hash)
                    .unwrap_or_default(),
                peer_call_id,
                attempt_id: NEXT_RELAY_DISCOVERY_TEST_ATTEMPT_ID.fetch_add(1, Ordering::Relaxed),
                attempt_number: attempt + 1,
            };
            let mut trace = TemporaryPeerTestTrace::attempt(identity);
            let result =
                find_live_kernel_once_with_test_trace(config, kernel_ref, &mut trace).await;
            trace.finish(if result.is_ok() {
                "discovery_attempt_returned_ok"
            } else {
                "discovery_attempt_returned_error"
            });
            result
        } else {
            find_live_kernel_once(config, kernel_ref).await
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let result = find_live_kernel_once(config, kernel_ref).await;
        match result {
            Ok(Some(kernel)) => return Ok(kernel),
            Ok(None) => {
                last_error = Some(DaemonError::LocalTransport {
                    operation: "get_live_kernel",
                    message: format!("kernel `{kernel_ref}` is not currently visible on relay"),
                });
            }
            Err(error) => {
                let give_up =
                    is_admission_refusal(&error) || cloud_was_silent(&error, asked.elapsed());
                last_error = Some(error);
                if give_up {
                    break;
                }
            }
        }
        pause_after_attempt(config, kernel_ref, attempt, began).await;
    }
    Err(last_error.unwrap_or_else(|| DaemonError::LocalTransport {
        operation: "get_live_kernel",
        message: format!("kernel `{kernel_ref}` did not appear on relay"),
    }))
}

/// The pause after an attempt of a look for `kernel_ref` that began at `began`. The last attempt
/// comes when Cloud may be asked for a newer list, mostly a quarter of a second later and never
/// more than one: else all of them can use a list from before `kernel_ref` connected.
async fn pause_after_attempt(
    config: &DaemonConfig,
    kernel_ref: &str,
    attempt: usize,
    began: tokio::time::Instant,
) {
    if attempt + 1 >= RELAY_METADATA_ATTEMPTS {
        return;
    }
    let delay = RELAY_METADATA_RETRY_BASE_DELAY_MS * (attempt as u64 + 1);
    tokio::time::sleep(Duration::from_millis(delay)).await;
    if attempt + 2 == RELAY_METADATA_ATTEMPTS {
        let more = authorization::until_last_attempt(config, kernel_ref, began).await;
        tokio::time::sleep(more).await;
    }
}

/// Cloud gave no answer for so long that another attempt could hold its caller up as long again.
fn cloud_was_silent(error: &DaemonError, took: Duration) -> bool {
    took >= cache::MISSING_QUESTION_GAP
        && matches!(
            error,
            DaemonError::LocalTransport {
                operation: "cloud relay request",
                message,
            } if !message.starts_with("cloud relay request failed with ")
        )
}

/// The settings to look for `peer_ref` with, which may be the worker of a hosted slice. Cloud
/// never lists that one, so it is looked for with the grant for exactly this target. For any other
/// kernel each attempt makes its own grant: one made here would hide a kernel that connected
/// since.
pub async fn peer_search_config(
    config: &DaemonConfig,
    peer_ref: &str,
) -> Result<DaemonConfig, DaemonError> {
    if !peer_ref.starts_with("slice:") {
        return Ok(config.clone());
    }
    crate::runtime::cloud_api_client::relay_metadata_discovery_config_for(config, peer_ref).await
}

/// `get_live_kernel` for a peer that may be the worker of a hosted slice.
pub async fn get_live_peer(
    config: &DaemonConfig,
    peer_ref: &str,
) -> Result<RelayKernelPresence, DaemonError> {
    get_live_kernel(&peer_search_config(config, peer_ref).await?, peer_ref).await
}

/// `get_live_kernel` for one request that may wait: if `kernel_id` is not there and this look
/// used a list from before the call, it looks once more with the next list, after 5 s at most.
pub async fn find_live_kernel(
    config: &DaemonConfig,
    kernel_id: &str,
) -> Result<RelayKernelPresence, DaemonError> {
    let since = tokio::time::Instant::now();
    let missing = match get_live_kernel(config, kernel_id).await {
        Err(
            error @ DaemonError::LocalTransport {
                operation: "get_live_kernel",
                ..
            },
        ) => error,
        found_or_failed => return found_or_failed,
    };
    let looked = tokio::time::Instant::now();
    if !authorization::wait_for_newer_list(config, kernel_id, since, looked).await {
        return Err(missing);
    }
    get_live_kernel(config, kernel_id).await
}

pub async fn find_live_kernel_once(
    config: &DaemonConfig,
    kernel_ref: &str,
) -> Result<Option<RelayKernelPresence>, DaemonError> {
    let response = query_relay_once(
        config,
        None,
        RelayMetadataQuery::GetLiveKernel {
            kernel_ref: kernel_ref.to_string(),
        },
    )
    .await?;
    match response {
        RelayEnvelope::ClientMetadataResponse {
            kernel,
            error: None,
            ..
        } => Ok(kernel),
        RelayEnvelope::ClientMetadataResponse {
            error: Some(error), ..
        } => Err(DaemonError::LocalTransport {
            operation: "get_live_kernel",
            message: error.message,
        }),
        other => Err(DaemonError::LocalTransport {
            operation: "get_live_kernel",
            message: format!("unexpected relay response: {other:?}"),
        }),
    }
}

#[cfg(any(test, feature = "test-support"))]
async fn find_live_kernel_once_with_test_trace(
    config: &DaemonConfig,
    kernel_ref: &str,
    trace: &mut TemporaryPeerTestTrace,
) -> Result<Option<RelayKernelPresence>, DaemonError> {
    let response = query_relay_once_with_test_trace(
        config,
        RelayMetadataQuery::GetLiveKernel {
            kernel_ref: kernel_ref.to_string(),
        },
        trace,
    )
    .await?;
    match response {
        RelayEnvelope::ClientMetadataResponse {
            kernel,
            error: None,
            ..
        } => Ok(kernel),
        RelayEnvelope::ClientMetadataResponse {
            error: Some(error), ..
        } => Err(DaemonError::LocalTransport {
            operation: "get_live_kernel",
            message: error.message,
        }),
        other => Err(DaemonError::LocalTransport {
            operation: "get_live_kernel",
            message: format!("unexpected relay response: {other:?}"),
        }),
    }
}

async fn query_relay(
    config: &DaemonConfig,
    main: Option<&dyn RelayMetadataPort>,
    query: RelayMetadataQuery,
) -> Result<RelayEnvelope, DaemonError> {
    let relay = backoff_key(config);
    admit_or_back_off(&relay)?;
    let result = query_relay_attempts(config, main, query).await;
    record_dial_outcome(&relay, &result);
    result
}

fn backoff_key(config: &DaemonConfig) -> String {
    config.relay_url.clone().unwrap_or_default()
}

/// A relay that just failed to answer is not dialed again until its backoff
/// has passed; callers get the dial's failure and the wait instead of a new
/// connection, so they classify it as they did the dial (a stopped slice relay
/// refuses, a struggling one times out).
fn admit_or_back_off(relay: &str) -> Result<(), DaemonError> {
    backoff::ConnectBackoff::shared()
        .admit(relay, tokio::time::Instant::now())
        .map_err(|refused| DaemonError::LocalTransport {
            operation: refused.failure.operation,
            message: format!(
                "{}; relay unreachable, retry in {} seconds",
                refused.failure.message,
                refused.left.as_secs_f64().ceil() as u64
            ),
        })
}

fn record_dial_outcome<T>(relay: &str, result: &Result<T, DaemonError>) {
    let shared = backoff::ConnectBackoff::shared();
    match result.as_ref().err().and_then(unreachable_failure) {
        Some(failure) => shared.record_failure(
            relay,
            tokio::time::Instant::now(),
            0.5 + rand::random::<f64>() / 2.0,
            failure,
        ),
        None => shared.record_success(relay),
    }
}

fn unreachable_failure(error: &DaemonError) -> Option<backoff::Failure> {
    match error {
        DaemonError::LocalTransport { operation, message }
            if *operation == "connect relay metadata socket"
                || relay_metadata_error_is_retryable(error) =>
        {
            Some(backoff::Failure {
                operation,
                message: message.clone(),
            })
        }
        _ => None,
    }
}

async fn query_relay_attempts(
    config: &DaemonConfig,
    main: Option<&dyn RelayMetadataPort>,
    query: RelayMetadataQuery,
) -> Result<RelayEnvelope, DaemonError> {
    let mut last_error = None;
    for attempt in 0..RELAY_METADATA_ATTEMPTS {
        match query_relay_once(config, main, query.clone()).await {
            Ok(response) => return Ok(response),
            Err(error) if relay_metadata_error_is_retryable(&error) => {
                crate::logging::warn_with_fields(
                    "daemon.relay_discovery",
                    "relay metadata query attempt failed",
                    serde_json::json!({
                        "attempt": attempt + 1,
                        "max_attempts": RELAY_METADATA_ATTEMPTS,
                        "error": error.to_string(),
                    }),
                );
                last_error = Some(error);
                if attempt + 1 < RELAY_METADATA_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(
                        RELAY_METADATA_RETRY_BASE_DELAY_MS
                            * u64::try_from(attempt + 1).unwrap_or(1),
                    ))
                    .await;
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| DaemonError::LocalTransport {
        operation: "relay_metadata_query",
        message: "relay metadata query failed without an error".to_string(),
    }))
}

async fn query_relay_once(
    config: &DaemonConfig,
    main: Option<&dyn RelayMetadataPort>,
    query: RelayMetadataQuery,
) -> Result<RelayEnvelope, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    return query_relay_once_inner(config, main, query, None).await;
    #[cfg(not(any(test, feature = "test-support")))]
    query_relay_once_inner(config, main, query).await
}

#[cfg(any(test, feature = "test-support"))]
async fn query_relay_once_with_test_trace(
    config: &DaemonConfig,
    query: RelayMetadataQuery,
    trace: &mut TemporaryPeerTestTrace,
) -> Result<RelayEnvelope, DaemonError> {
    query_relay_once_inner(config, None, query, Some(trace)).await
}

// MP-08 / MP-10 / MP-11: keep relay TLS discovery out of every caller's
// inline future frame; the body keeps admission, receipts and timeouts deferred.
type RelayMetadataFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<RelayEnvelope, DaemonError>> + Send + 'a>,
>;

#[inline(never)]
fn query_relay_once_inner<'a>(
    config: &'a DaemonConfig,
    main: Option<&'a dyn RelayMetadataPort>,
    query: RelayMetadataQuery,
    #[cfg(any(test, feature = "test-support"))] trace: Option<&'a mut TemporaryPeerTestTrace>,
) -> RelayMetadataFuture<'a> {
    #[cfg(any(test, feature = "test-support"))]
    let pending = query_relay_once_body(config, main, query, trace);
    #[cfg(not(any(test, feature = "test-support")))]
    let pending = query_relay_once_body(config, main, query);
    Box::pin(pending)
}

async fn query_relay_once_body(
    config: &DaemonConfig,
    main: Option<&dyn RelayMetadataPort>,
    query: RelayMetadataQuery,
    #[cfg(any(test, feature = "test-support"))] mut trace: Option<&mut TemporaryPeerTestTrace>,
) -> Result<RelayEnvelope, DaemonError> {
    use crate::runtime::cloud_api_client::{
        relay_metadata_discovery_config_granting, relay_metadata_discovery_config_to_find,
    };
    let discovery_config = match &query {
        // The kernel may have connected after the kept list was read. A grant from that list
        // hides it from the relay's answer.
        RelayMetadataQuery::GetLiveKernel { kernel_ref } => {
            relay_metadata_discovery_config_to_find(config, kernel_ref, Duration::ZERO).await?
        }
        _ => {
            let granted = authorization::GrantedKernels::for_query(&query);
            relay_metadata_discovery_config_granting(config, granted).await?
        }
    };
    if discovery_config.cloud_relay.is_some() {
        return inventory_batches::query(&discovery_config, main, query).await;
    }
    let config = &discovery_config;
    let relay_url = config
        .relay_url
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "relay_metadata_query",
            message: "relay_url is not configured".to_string(),
        })?;
    let relay_token = authorization::metadata_token(config).await?;
    let request_timeout = Duration::from_millis(config.relay_request_timeout_ms);
    let request_id = format!(
        "relay-meta-{}-{}",
        std::process::id(),
        RELAY_METADATA_REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed) + 1
    );
    let request = RelayEnvelope::ClientMetadataRequest {
        request_id: request_id.clone(),
        auth_token: relay_token,
        query,
    };
    // The connection the kernel already holds answers without a new handshake; only a kernel
    // with no connection to this relay opens a socket of its own.
    if let Some(main) = main {
        if let Some(response) = main
            .query(&relay_url, request.clone(), request_timeout)
            .await?
        {
            return Ok(response);
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(trace) = trace.as_deref_mut() {
        trace.record("discovery_connect_started", None);
    }
    #[cfg(any(test, feature = "test-support"))]
    let mut socket_trace = trace
        .as_deref()
        .map(|trace| TemporaryPeerTestTrace::socket(trace.identity));
    let mut relay_frames = chariox_relay::frame_transport::FrameReceiver::default();
    let (mut socket, _) = timeout(
        request_timeout,
        crate::transport::relay_socket_connect::connect(&relay_url),
    )
    .await
    .map_err(|_| {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(trace) = trace.as_deref_mut() {
            trace.record("discovery_connect_timed_out", None);
            trace.record("discovery_connect_future_cancelled", None);
        }
        DaemonError::LocalTransport {
            operation: "connect relay metadata socket",
            message: format!("timed out after {}ms", config.relay_request_timeout_ms),
        }
    })?
    .map_err(|error| {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(trace) = trace.as_deref_mut() {
            trace.record("discovery_connect_failed", None);
        }
        DaemonError::LocalTransport {
            operation: "connect relay metadata socket",
            message: error.to_string(),
        }
    })?;
    #[cfg(any(test, feature = "test-support"))]
    {
        let local_addr = relay_discovery_test_local_addr(&socket);
        if let Some(trace) = trace.as_deref_mut() {
            trace.record("discovery_connect_completed", local_addr);
        }
        if let Some(socket_trace) = socket_trace.as_mut() {
            socket_trace.set_local_addr(local_addr);
        }
    }
    let response = async {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(trace) = trace.as_deref_mut() {
            trace.record(
                "metadata_write_started",
                socket_trace.as_ref().and_then(|trace| trace.local_addr),
            );
        }
        timeout(
            request_timeout,
            socket.send(Message::Text(
                serde_json::to_string(&request)
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "serialize relay metadata request",
                        message: error.to_string(),
                    })?
                    .into(),
            )),
        )
        .await
        .map_err(|_| {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(trace) = trace.as_deref_mut() {
                trace.record(
                    "metadata_write_timed_out",
                    socket_trace.as_ref().and_then(|trace| trace.local_addr),
                );
            }
            DaemonError::LocalTransport {
                operation: "write relay metadata request",
                message: format!("timed out after {}ms", config.relay_request_timeout_ms),
            }
        })?
        .map_err(|error| {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(trace) = trace.as_deref_mut() {
                trace.record(
                    "metadata_write_failed",
                    socket_trace.as_ref().and_then(|trace| trace.local_addr),
                );
            }
            DaemonError::LocalTransport {
                operation: "write relay metadata request",
                message: error.to_string(),
            }
        })?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(trace) = trace.as_deref_mut() {
            trace.record(
                "metadata_write_succeeded",
                socket_trace.as_ref().and_then(|trace| trace.local_addr),
            );
        }
        match timeout(
            request_timeout,
            chariox_relay::frame_transport::read_message(&mut socket, &mut relay_frames),
        )
        .await
        .map_err(|_| DaemonError::LocalTransport {
            operation: "read relay metadata response",
            message: format!("timed out after {}ms", config.relay_request_timeout_ms),
        })? {
            Some(Ok(Message::Text(text))) => serde_json::from_str::<RelayEnvelope>(&text)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "decode relay metadata response",
                    message: error.to_string(),
                })
                .and_then(|response| match &response {
                    RelayEnvelope::ClientMetadataResponse {
                        request_id: response_id,
                        ..
                    } if response_id == &request_id => Ok(response),
                    // MP-08/MP-11: the relay closes refused metadata admission.
                    RelayEnvelope::Close { reason, .. } => Err(DaemonError::LocalTransport {
                        operation: "relay metadata admission",
                        message: format!("relay refused metadata request: {reason}"),
                    }),
                    _ => Err(DaemonError::LocalTransport {
                        operation: "decode relay metadata response",
                        message: "relay metadata response does not match request".to_string(),
                    }),
                }),
            Some(Ok(Message::Close(_))) | None => Err(DaemonError::LocalTransport {
                operation: "read relay metadata response",
                message: "relay closed metadata connection".to_string(),
            }),
            Some(Ok(_)) => Err(DaemonError::LocalTransport {
                operation: "read relay metadata response",
                message: "relay returned a non-text metadata frame".to_string(),
            }),
            Some(Err(error)) => Err(DaemonError::LocalTransport {
                operation: "read relay metadata response",
                message: error.to_string(),
            }),
        }
    }
    .await;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(trace) = trace.as_deref_mut() {
        trace.record(
            if response.is_ok() {
                "metadata_response_received"
            } else {
                "metadata_response_failed"
            },
            socket_trace.as_ref().and_then(|trace| trace.local_addr),
        );
        trace.record(
            "discovery_close_started",
            socket_trace.as_ref().and_then(|trace| trace.local_addr),
        );
    }
    let _ = socket.close(None).await;
    let _ = timeout(RELAY_METADATA_CLOSE_TIMEOUT, async {
        while let Some(message) = socket.next().await {
            match message {
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
    })
    .await;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(trace) = trace {
        trace.record(
            "discovery_close_drained",
            socket_trace.as_ref().and_then(|trace| trace.local_addr),
        );
    }
    response
}

/// The service answered and said no. A retry in this operation cannot change that.
pub fn is_admission_refusal(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::CloudDiscoveryLimited { .. }
            | DaemonError::LocalTransport {
                operation: "relay metadata admission",
                ..
            }
    )
}

fn relay_metadata_error_is_retryable(error: &DaemonError) -> bool {
    match error {
        DaemonError::LocalTransport { operation, message } => {
            matches!(
                *operation,
                "connect relay metadata socket"
                    | "write relay metadata request"
                    | "read relay metadata response"
            ) && (message.contains("timed out")
                || message.contains("Operation timed out")
                || message.contains("Connection reset")
                || message.contains("connection closed")
                || message.contains("relay closed metadata connection"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    async fn metadata_query_reports_the_relay_refusal_reason() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let _ = socket.next().await;
            socket
                .send(Message::Text(
                    serde_json::to_string(&RelayEnvelope::Close {
                        reason: "relay token action not allowed".to_string(),
                        kernel_reload: false,
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            let _ = timeout(Duration::from_secs(1), socket.next()).await;
        });
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some(format!("ws://{addr}"));
        config.relay_token = Some("metadata-fixture-token".to_string());
        config.relay_request_timeout_ms = 1_000;
        let error = query_relay_once(&config, None, RelayMetadataQuery::ListLiveMachines)
            .await
            .expect_err("a refused metadata request is an error");
        server.await.unwrap();
        assert!(
            error.to_string().contains("relay token action not allowed"),
            "MP-08: the relay refusal must not be reported as a mismatched reply: {error}"
        );
    }

    /// MP-08 / MP-11: a poll the backoff refuses answers with the dial failure that
    /// started the delay, so callers still tell a stopped slice relay from a timeout.
    #[tokio::test]
    async fn a_poll_refused_by_the_backoff_names_the_dial_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some(format!("ws://{addr}"));
        config.relay_token = Some("metadata-fixture-token".to_string());
        config.relay_request_timeout_ms = 1_000;
        let Some(DaemonError::LocalTransport {
            operation: dialed_operation,
            message: dialed_message,
        }) = list_live_machines(&config).await.err()
        else {
            panic!("the first poll dials the closed port and fails to connect");
        };
        assert!(
            dialed_message.contains("Connection refused"),
            "{dialed_message}"
        );
        let refused = list_live_machines(&config).await.err();
        let Some(DaemonError::LocalTransport { operation, message }) = &refused else {
            panic!("{refused:?}");
        };
        assert_eq!(*operation, dialed_operation, "{refused:?}");
        assert!(
            message.contains(&dialed_message) && message.contains("retry in"),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn an_unreachable_relay_is_not_dialed_again_on_every_poll() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = std::sync::Arc::new(AtomicU64::new(0));
        let counter = std::sync::Arc::clone(&accepted);
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::Relaxed);
                drop(stream);
            }
        });
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some(format!("ws://{addr}"));
        config.relay_token = Some("metadata-fixture-token".to_string());
        config.relay_request_timeout_ms = 1_000;
        for _ in 0..5 {
            let _ = list_live_machines(&config).await;
        }
        server.abort();
        let dials = accepted.load(Ordering::Relaxed);
        assert!(
            dials <= RELAY_METADATA_ATTEMPTS as u64,
            "five polls of a relay that drops every connection dialed it {dials} times"
        );
    }

    #[tokio::test]
    async fn metadata_query_rejects_response_for_another_request() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let request = match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    serde_json::from_str::<RelayEnvelope>(&text).unwrap()
                }
                other => panic!("expected metadata request, received {other:?}"),
            };
            assert!(matches!(
                request,
                RelayEnvelope::ClientMetadataRequest { .. }
            ));
            socket
                .send(Message::Text(
                    serde_json::to_string(&RelayEnvelope::ClientMetadataResponse {
                        request_id: "another-request".to_string(),
                        machines: Some(Vec::new()),
                        kernels: None,
                        kernel: None,
                        error: None,
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            let _ = timeout(Duration::from_secs(1), socket.next()).await;
        });
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some(format!("ws://{addr}"));
        config.relay_token = Some("metadata-fixture-token".to_string());
        config.relay_request_timeout_ms = 1_000;
        let response = query_relay_once(&config, None, RelayMetadataQuery::ListLiveMachines).await;
        server.await.unwrap();
        assert!(
            response.is_err(),
            "uncorrelated metadata must not become inventory evidence"
        );
    }

    #[tokio::test]
    async fn metadata_query_closes_websocket_after_response() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test websocket should bind");
        let addr = listener
            .local_addr()
            .expect("test websocket should have an address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener
                .accept()
                .await
                .expect("metadata client should connect");
            let mut socket = accept_async(stream)
                .await
                .expect("metadata websocket should accept");
            let request = match socket.next().await {
                Some(Ok(Message::Text(text))) => serde_json::from_str::<RelayEnvelope>(&text)
                    .expect("metadata request should decode"),
                other => panic!("expected metadata request, received {other:?}"),
            };
            let RelayEnvelope::ClientMetadataRequest { request_id, .. } = request else {
                panic!("expected metadata request envelope");
            };
            socket
                .send(Message::Text(
                    serde_json::to_string(&RelayEnvelope::ClientMetadataResponse {
                        request_id,
                        machines: Some(Vec::new()),
                        kernels: None,
                        kernel: None,
                        error: None,
                    })
                    .expect("metadata response should encode")
                    .into(),
                ))
                .await
                .expect("metadata response should send");

            let close = timeout(Duration::from_secs(1), socket.next())
                .await
                .expect("metadata client should close promptly");
            assert!(
                matches!(close, Some(Ok(Message::Close(_)))),
                "metadata client should complete a websocket close handshake, received {close:?}"
            );
        });

        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some(format!("ws://{addr}"));
        config.relay_token = Some("metadata-test-token".to_string());
        config.relay_request_timeout_ms = 1_000;

        let response = query_relay_once(&config, None, RelayMetadataQuery::ListLiveMachines)
            .await
            .expect("metadata query should succeed");
        assert!(matches!(
            response,
            RelayEnvelope::ClientMetadataResponse {
                machines: Some(machines),
                ..
            } if machines.is_empty()
        ));
        server
            .await
            .expect("metadata websocket server should finish");
    }
}

#[cfg(test)]
mod authorization_tests;
#[cfg(test)]
mod grant_wait_tests;
