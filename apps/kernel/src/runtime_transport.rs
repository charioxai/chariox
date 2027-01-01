// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::VecDeque;
use std::future::Future;
use std::io::{Read, Write};
use std::net::TcpListener as StdTcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Mutex, OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        handshake::server::ErrorResponse,
        http::StatusCode,
        protocol::{frame::coding::CloseCode, CloseFrame, Message},
    },
};

use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::local::KernelConnectionClass;
use crate::runtime::command::{KernelCommand, KernelCommandPriority, KernelCommandSource};
use crate::runtime::event_log::EventLog;
use crate::runtime::projection::TransportHealthStore;
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{
    kernel_subscription_scope, map_kernel_error, requested_heartbeat_interval, serialize_frame,
    KernelEvent, KernelIncomingFrame, KernelOutgoingFrame, KernelSubscriptionScope,
    KernelTransportError, ROOM_LIST_SENTINEL_ID, ROOM_LIST_SUBSCRIPTION_SCOPE,
};

pub(crate) mod agent_cli;
mod local_auth;
mod local_presence;
pub(crate) mod machine_kernel_presence;
pub(crate) mod unix_access;

pub(crate) use chariox_kernel_state::runtime_transport::command_cache;
mod outbound;
mod outgoing;
mod room_list_due;
mod socket_options;
mod subscription_projection;
mod subscriptions;
pub(crate) use room_list_due::{RoomListDue, RoomListSequences};
pub(crate) use subscriptions::await_subscription_work_with_heartbeats;

pub(crate) use subscription_projection::{
    session_projection_events, session_projection_events_for_scope,
};

pub(crate) use command_cache::COMMAND_RESULT_CACHE_LIMIT;
use command_cache::{
    request_is_cacheable, CommandFingerprint, CommandReservation, CommandResultCache,
};
use local_auth::KernelLocalAuth;
use outgoing::{try_send_outgoing_frame, KernelOutgoingSender};
#[cfg(test)]
pub(crate) use subscriptions::watch_subscription_state;
pub(crate) use subscriptions::WatchResult;
use subscriptions::{
    emit_replay_gap_snapshot, replay_recent_events, run_subscription_loop, ReplaySubscriptionResult,
};

const KERNEL_ROUTING_ACCESS_REQUIRED: &str = "Run `chariox access request --no-wait` on your local kernel, then retry after the owner approves.";

pub(crate) const WATCH_INTERVAL_MS: u64 = 100;
pub(crate) const ROOM_LIST_ROW_COALESCE_MS: u64 = 500;
const PUMP_INTERVAL_MS: u64 = 500;
/// At most half the process shutdown budget: the subsystem cleanup after it withdraws cards and
/// stops provider utilities, and must still run before the watchdog ends the process.
const PROVIDER_OUTPUT_PUMP_STOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
const IDLE_PUMP_INTERVAL_MS: u64 = 5_000;
pub(crate) const SESSION_SNAPSHOT_RECONCILIATION_INTERVAL_TICKS: u64 = 300;
const HEARTBEAT_INTERVAL_TICKS: u64 = 50;
const RELAY_DISCOVERY_INTERVAL_TICKS: u64 = 150;
const ROOM_LIST_INTERVAL_TICKS: u64 = 100;
const DURABLE_SNAPSHOT_POLL_INTERVAL_MS: u64 = 5_000;
const WEBSOCKET_PING_INTERVAL_MS: u64 = 5_000;
pub(super) const WEBSOCKET_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_KERNEL_LOCAL_AUTH_TOKEN_BYTES: u64 = 8 * 1024;
pub const KERNEL_LOCAL_AUTH_TOKEN_ENV: &str = "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN";
pub use chariox_kernel_base::boundary_constants::{
    KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV, KERNEL_RUNTIME_THREAD_STACK_SIZE,
};
pub(crate) const RECENT_EVENT_LIMIT: usize = 256;
const BACKPRESSURE_CLOSE_REASON: &str = "kernel transport overloaded; reconnecting";
pub const CONNECTION_INBOUND_REQUEST_LIMIT: usize = 32;
// Even the smallest process pool must outlast one saturated connection, so a
// stuck client cannot refuse other clients' health and control requests.
const MIN_PROCESS_INBOUND_REQUEST_LIMIT: usize = 2 * CONNECTION_INBOUND_REQUEST_LIMIT;
const MAX_PROCESS_INBOUND_REQUEST_LIMIT: usize = 256;
const PROCESS_INBOUND_REQUESTS_PER_CPU: usize = 8;
const RESERVED_INTERACTIVE_REQUESTS: usize = 8;
const _: () = assert!(
    MIN_PROCESS_INBOUND_REQUEST_LIMIT - RESERVED_INTERACTIVE_REQUESTS
        > CONNECTION_INBOUND_REQUEST_LIMIT
);
use chariox_kernel_base::boundary_helpers::KERNEL_LOCAL_AUTH_TOKEN;

/// Whether a periodic subscription refresh is due at `tick`. The tick advances by the ticks
/// that really passed, so a slow loop or a wake-up can jump over any given multiple of the interval;
/// the refresh therefore runs once a whole interval has passed since the last run (the first check
/// always runs), and `tick` may wrap.
pub(crate) fn interval_due(tick: u64, last_run: &mut Option<u64>, interval: u64) -> bool {
    let due = last_run.is_none_or(|last| tick.wrapping_sub(last) >= interval);
    if due {
        *last_run = Some(tick);
    }
    due
}

pub fn initialize_kernel_local_auth_from_env() -> Result<(), DaemonError> {
    if KERNEL_LOCAL_AUTH_TOKEN.get().is_some() {
        std::env::remove_var(KERNEL_LOCAL_AUTH_TOKEN_ENV);
        std::env::remove_var(KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV);
        return Ok(());
    }
    let environment_token = match std::env::var(KERNEL_LOCAL_AUTH_TOKEN_ENV) {
        Ok(value) if value.trim().is_empty() => {
            return Err(DaemonError::LocalTransport {
                operation: "configure kernel websocket auth",
                message: format!("{KERNEL_LOCAL_AUTH_TOKEN_ENV} must not be empty"),
            });
        }
        Ok(value) => Some(value.trim().to_string()),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(DaemonError::LocalTransport {
                operation: "configure kernel websocket auth",
                message: format!("{KERNEL_LOCAL_AUTH_TOKEN_ENV} must be valid UTF-8"),
            });
        }
    };
    let token_file = match std::env::var(KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV) {
        Ok(value) if value.trim().is_empty() => {
            return Err(DaemonError::LocalTransport {
                operation: "configure kernel websocket auth",
                message: format!("{KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV} must not be empty"),
            });
        }
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(DaemonError::LocalTransport {
                operation: "configure kernel websocket auth",
                message: format!("{KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV} must be valid UTF-8"),
            });
        }
    };
    std::env::remove_var(KERNEL_LOCAL_AUTH_TOKEN_ENV);
    std::env::remove_var(KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV);
    if environment_token.is_some() && token_file.is_some() {
        return Err(DaemonError::LocalTransport {
            operation: "configure kernel websocket auth",
            message: format!(
                "{KERNEL_LOCAL_AUTH_TOKEN_ENV} and {KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV} cannot both be set"
            ),
        });
    }
    let token = match (environment_token, token_file) {
        (Some(value), None) => Some(Arc::<str>::from(value)),
        (None, Some(path)) => Some(Arc::<str>::from(read_kernel_local_auth_token_file(&path)?)),
        (None, None) => None,
        (Some(_), Some(_)) => unreachable!(),
    };
    if token.is_some() {
        disable_kernel_process_dumpability()?;
    }
    let _ = KERNEL_LOCAL_AUTH_TOKEN.set(token);
    Ok(())
}

fn read_kernel_local_auth_token_file(path: &str) -> Result<String, DaemonError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options
        .open(path)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "read kernel websocket auth file",
            message: error.to_string(),
        })?;
    read_opened_kernel_local_auth_token_file(&mut file, path)
}

fn read_opened_kernel_local_auth_token_file(
    file: &mut std::fs::File,
    path: &str,
) -> Result<String, DaemonError> {
    use std::io::Read;

    let metadata = file
        .metadata()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "read kernel websocket auth file",
            message: error.to_string(),
        })?;
    if !metadata.file_type().is_file() {
        return Err(DaemonError::LocalTransport {
            operation: "read kernel websocket auth file",
            message: "auth file must be a regular file".to_string(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || metadata.len() > MAX_KERNEL_LOCAL_AUTH_TOKEN_BYTES
        {
            return Err(DaemonError::LocalTransport {
                operation: "read kernel websocket auth file",
                message:
                    "auth file must be a bounded, single-link file owned by the kernel user with mode 0600"
                        .to_string(),
            });
        }
    }
    let mut value = String::new();
    let read_result = (&mut *file)
        .take(MAX_KERNEL_LOCAL_AUTH_TOKEN_BYTES + 1)
        .read_to_string(&mut value);
    consume_opened_kernel_local_auth_token_path(path, &metadata)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let remaining_links = file
            .metadata()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "consume kernel websocket auth file",
                message: error.to_string(),
            })?
            .nlink();
        if remaining_links != 0 {
            return Err(DaemonError::LocalTransport {
                operation: "consume kernel websocket auth file",
                message: "auth file was not consumed from its validated descriptor".to_string(),
            });
        }
    }
    read_result.map_err(|error| DaemonError::LocalTransport {
        operation: "read kernel websocket auth file",
        message: error.to_string(),
    })?;
    if value.len() as u64 > MAX_KERNEL_LOCAL_AUTH_TOKEN_BYTES {
        return Err(DaemonError::LocalTransport {
            operation: "read kernel websocket auth file",
            message: "auth file exceeds byte limit".to_string(),
        });
    }
    let token = value.trim();
    if token.is_empty() {
        return Err(DaemonError::LocalTransport {
            operation: "configure kernel websocket auth",
            message: format!("{KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV} must not contain an empty token"),
        });
    }
    Ok(token.to_string())
}

fn consume_opened_kernel_local_auth_token_path(
    path: &str,
    opened_metadata: &std::fs::Metadata,
) -> Result<(), DaemonError> {
    let path_metadata =
        std::fs::symlink_metadata(path).map_err(|error| DaemonError::LocalTransport {
            operation: "consume kernel websocket auth file",
            message: error.to_string(),
        })?;
    if !path_metadata.file_type().is_file() || path_metadata.file_type().is_symlink() {
        return Err(DaemonError::LocalTransport {
            operation: "consume kernel websocket auth file",
            message: "auth file changed while it was being consumed".to_string(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path_metadata.dev() != opened_metadata.dev()
            || path_metadata.ino() != opened_metadata.ino()
        {
            return Err(DaemonError::LocalTransport {
                operation: "consume kernel websocket auth file",
                message: "auth file changed while it was being consumed".to_string(),
            });
        }
    }
    std::fs::remove_file(path).map_err(|error| DaemonError::LocalTransport {
        operation: "consume kernel websocket auth file",
        message: error.to_string(),
    })
}

pub(crate) use chariox_kernel_base::boundary_helpers::configured_kernel_local_auth_token;

#[cfg(target_os = "linux")]
fn disable_kernel_process_dumpability() -> Result<(), DaemonError> {
    let result = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) };
    if result == 0 {
        return Ok(());
    }
    Err(DaemonError::LocalTransport {
        operation: "harden kernel websocket auth",
        message: std::io::Error::last_os_error().to_string(),
    })
}

#[cfg(not(target_os = "linux"))]
fn disable_kernel_process_dumpability() -> Result<(), DaemonError> {
    Ok(())
}

pub(crate) fn process_inbound_request_limit() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .saturating_mul(PROCESS_INBOUND_REQUESTS_PER_CPU)
        .clamp(
            MIN_PROCESS_INBOUND_REQUEST_LIMIT,
            MAX_PROCESS_INBOUND_REQUEST_LIMIT,
        )
}

#[derive(Clone)]
struct InboundRequestAdmission {
    total: Arc<Semaphore>,
    non_interactive: Arc<Semaphore>,
}

struct InboundRequestPermit {
    _connection: OwnedSemaphorePermit,
    _total: OwnedSemaphorePermit,
    _non_interactive: Option<OwnedSemaphorePermit>,
}

impl InboundRequestAdmission {
    fn new(process_limit: usize) -> Self {
        Self {
            total: Arc::new(Semaphore::new(process_limit)),
            non_interactive: Arc::new(Semaphore::new(
                process_limit.saturating_sub(RESERVED_INTERACTIVE_REQUESTS),
            )),
        }
    }

    fn try_acquire(
        &self,
        connection: &Arc<Semaphore>,
        priority: &KernelCommandPriority,
    ) -> Result<InboundRequestPermit, TryAcquireError> {
        let connection = Arc::clone(connection).try_acquire_owned()?;
        let non_interactive = if *priority == KernelCommandPriority::Interactive {
            None
        } else {
            Some(Arc::clone(&self.non_interactive).try_acquire_owned()?)
        };
        let total = Arc::clone(&self.total).try_acquire_owned()?;
        Ok(InboundRequestPermit {
            _connection: connection,
            _total: total,
            _non_interactive: non_interactive,
        })
    }
}

#[derive(Debug, Clone)]
struct KernelSubscription {
    session_id: String,
    attachment_id: String,
    subscription_scope: KernelSubscriptionScope,
    /// Protocol 403: whether the subscription carries passkey prompts.
    connection_class: KernelConnectionClass,
    /// Protocol 596: the interval of this subscription's `heartbeat` events.
    heartbeat_interval: Duration,
}

#[derive(Debug)]
struct KernelTransportRuntime {
    event_log: EventLog<KernelEvent>,
    command_result_cache: CommandResultCache,
    /// Durable at-most-once command ledger for own-machine external agents so a
    /// kernel stop/crash mid-flight fences repeats with `kernel_outcome_unknown`
    /// and settled receipts survive restarts and >256 KiB answers.
    external_agent_ledger: crate::runtime::kernel_gateway::ledger::GatewayLedger,
    _external_agent_ledger_dir: Option<tempfile::TempDir>,
    transport_health: TransportHealthStore,
    /// Row 1770: "send now" presses reach the agent's line in the order they came in.
    send_order: crate::transport::relay_client::BrowserInputOrder,
}

impl Default for KernelTransportRuntime {
    fn default() -> Self {
        Self::new(TransportHealthStore::default())
    }
}

impl KernelTransportRuntime {
    fn new(transport_health: TransportHealthStore) -> Self {
        let ledger_dir = tempfile::Builder::new()
            .prefix("chariox-ext-ledger-")
            .tempdir()
            .ok();
        let ledger_path = ledger_dir
            .as_ref()
            .map(|dir| dir.path().join("external-agent-command-ledger.jsonl"))
            .unwrap_or_else(|| std::env::temp_dir().join("chariox-ext-ledger-fallback.jsonl"));
        Self {
            event_log: EventLog::new(RECENT_EVENT_LIMIT),
            command_result_cache: CommandResultCache::default(),
            external_agent_ledger: crate::runtime::kernel_gateway::ledger::GatewayLedger::open(
                ledger_path,
            ),
            _external_agent_ledger_dir: ledger_dir,
            transport_health,
            send_order: Default::default(),
        }
    }

    fn new_with_persistent_event_ids(
        transport_health: TransportHealthStore,
        event_counter_path: impl Into<std::path::PathBuf>,
    ) -> Result<Self, DaemonError> {
        let event_counter_path = event_counter_path.into();
        let command_result_cache_path = event_counter_path.with_file_name("command-results.jsonl");
        let external_agent_ledger_path =
            event_counter_path.with_file_name("external-agent-command-ledger.jsonl");
        Ok(Self {
            event_log: EventLog::new_with_persistent_event_store(
                RECENT_EVENT_LIMIT,
                event_counter_path.clone(),
                event_counter_path.with_file_name("events.jsonl"),
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "reserve kernel event ids",
                message: error.to_string(),
            })?,
            command_result_cache: CommandResultCache::new_with_persistent_path(
                command_result_cache_path,
            )
            .map_err(|error| DaemonError::LocalTransport {
                operation: "load kernel command result cache",
                message: error.to_string(),
            })?,
            external_agent_ledger: crate::runtime::kernel_gateway::ledger::GatewayLedger::open(
                external_agent_ledger_path,
            ),
            _external_agent_ledger_dir: None,
            transport_health,
            send_order: Default::default(),
        })
    }
}

#[derive(Debug)]
struct ConnectionState {
    same_computer: bool,
    // MD-3: generated after admission, stable only for this live connection.
    local_terminal_id: String,
    terminal_lifetime: crate::runtime::command::TerminalLifetime,
    browser_terminal_contexts: std::collections::BTreeMap<
        (String, String),
        crate::runtime::kernel_browser_host::TerminalLease,
    >,
    subscription: Option<KernelSubscription>,
    watch_task: Option<JoinHandle<()>>,
    resource_watch: Option<(
        String,
        crate::transport::kernel_resource_feed::KernelResourceWatchSender,
    )>,
    outside_wait_requests:
        std::collections::BTreeMap<String, crate::runtime::state::OutsideWaitGuard>,
    /// Row 1475: one-shot request IDs admitted for a verified same-machine owner shell
    /// completing initial unlinked Cloud enrollment over `ws+unix://`.
    local_owner_cloud_bootstrap_requests: std::collections::BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct ConnectionCloseCommand {
    reason: String,
}

struct TransportConnectionGuard {
    transport_health: TransportHealthStore,
}

impl Drop for TransportConnectionGuard {
    fn drop(&mut self) {
        self.transport_health.record_connection_closed();
    }
}

pub async fn run_kernel_websocket_server<F>(
    app: Arc<Mutex<DaemonApp>>,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    run_kernel_websocket_server_with_router(router, shutdown).await
}

pub(crate) async fn run_kernel_websocket_server_with_router<F>(
    router: Arc<CommandRouter>,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let (bind_host, bind_port) = router.kernel_websocket_bind_address();
    let bind_started = Instant::now();
    let boot_listener = KernelBootListener::bind(&bind_host, bind_port)?;
    crate::logging::info_with_fields(
        "daemon.startup",
        "kernel websocket listener bound",
        serde_json::json!({
            "bind_ms": bind_started.elapsed().as_millis(),
            "bind_host": bind_host,
            "bind_port": bind_port,
        }),
    );
    run_kernel_websocket_server_with_router_on_boot_listener(router, boot_listener, None, shutdown)
        .await
}

pub async fn run_kernel_websocket_server_on_listener<F>(
    app: Arc<Mutex<DaemonApp>>,
    listener: StdTcpListener,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    initialize_kernel_local_auth_from_env()?;
    run_kernel_websocket_server_on_listener_with_auth(
        app,
        listener,
        KernelLocalAuth::host_token_or_unconfigured(configured_kernel_local_auth_token()),
        shutdown,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn run_kernel_websocket_server_with_router_on_listener<F>(
    router: Arc<CommandRouter>,
    listener: StdTcpListener,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let boot_listener = KernelBootListener::from_std_listener(listener)?;
    run_kernel_websocket_server_with_router_on_boot_listener(router, boot_listener, None, shutdown)
        .await
}

pub(crate) async fn run_kernel_websocket_server_with_router_on_boot_listener<F>(
    router: Arc<CommandRouter>,
    boot_listener: KernelBootListener,
    unix_listener: Option<crate::local::LocalIpcListener>,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    // Row 249: keep the booting 503 listener active (with the local auth token
    // file already written) until every local transport dependency is ready,
    // then hand off the same socket and auth credential directly to accept().
    let mcp_listener = crate::transport::mcp_server::bind_mcp_http_server(&router).await?;
    // The kernel binds the local socket at start; only listener-less callers bind it here.
    let unix_listener = match unix_listener {
        Some(listener) => listener,
        None => crate::local::ipc::LocalIpcListener::bind(router.kernel_local_socket_path())
            .map_err(|e| {
                crate::runtime::kernel_access::error(format!("bind Unix websocket: {e}"))
            })?,
    };
    let transport_health = router.transport_health_store();
    let event_counter_path = router.kernel_event_counter_path();
    let runtime = Arc::new(KernelTransportRuntime::new_with_persistent_event_ids(
        transport_health,
        event_counter_path,
    )?);
    let _local_presence = match boot_listener.local_addr() {
        Ok(local_addr) => {
            local_presence::LocalKernelPresenceLease::start_for_addr(&router, local_addr).await
        }
        Err(_) => None,
    };
    let (std_listener, local_auth, _local_auth_token_file) = boot_listener.into_ready_parts()?;
    let listener = adopt_std_listener(std_listener, "kernel websocket")?;
    run_kernel_websocket_server_ready(
        router,
        listener,
        mcp_listener,
        unix_listener,
        runtime,
        local_auth,
        shutdown,
    )
    .await
}

async fn run_kernel_websocket_server_on_listener_with_auth<F>(
    app: Arc<Mutex<DaemonApp>>,
    listener: StdTcpListener,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let listener = adopt_std_listener(listener, "kernel websocket")?;
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    run_kernel_websocket_server_with_bound_listener(router, listener, local_auth, shutdown).await
}

#[cfg(test)]
async fn run_kernel_websocket_server_on_listeners_with_auth<F>(
    app: Arc<Mutex<DaemonApp>>,
    listener: StdTcpListener,
    mcp_listener: StdTcpListener,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let listener = adopt_std_listener(listener, "kernel websocket")?;
    let mcp_listener = adopt_std_listener(mcp_listener, "runtime mcp")?;
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        app,
        crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    run_kernel_websocket_server_with_bound_listeners(
        router,
        listener,
        mcp_listener,
        local_auth,
        shutdown,
    )
    .await
}

fn adopt_std_listener(
    listener: StdTcpListener,
    listener_name: &'static str,
) -> Result<TcpListener, DaemonError> {
    listener
        .set_nonblocking(true)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "configure pre-bound listener",
            message: format!("{listener_name}: {error}"),
        })?;
    TcpListener::from_std(listener).map_err(|error| DaemonError::LocalTransport {
        operation: "adopt pre-bound listener",
        message: format!("{listener_name}: {error}"),
    })
}

async fn run_kernel_websocket_server_with_bound_listener<F>(
    router: Arc<CommandRouter>,
    listener: TcpListener,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    run_kernel_websocket_server_with_bound_listener_and_unix(
        router, listener, None, local_auth, shutdown,
    )
    .await
}

async fn run_kernel_websocket_server_with_bound_listener_and_unix<F>(
    router: Arc<CommandRouter>,
    listener: TcpListener,
    unix_listener: Option<crate::local::LocalIpcListener>,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let mcp_listener = crate::transport::mcp_server::bind_mcp_http_server(&router).await?;
    run_kernel_websocket_server_with_bound_listeners_and_unix(
        router,
        listener,
        mcp_listener,
        unix_listener,
        local_auth,
        shutdown,
    )
    .await
}

#[cfg(test)]
async fn run_kernel_websocket_server_with_bound_listeners<F>(
    router: Arc<CommandRouter>,
    listener: TcpListener,
    mcp_listener: TcpListener,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    run_kernel_websocket_server_with_bound_listeners_and_unix(
        router,
        listener,
        mcp_listener,
        None,
        local_auth,
        shutdown,
    )
    .await
}

async fn run_kernel_websocket_server_with_bound_listeners_and_unix<F>(
    router: Arc<CommandRouter>,
    listener: TcpListener,
    mcp_listener: TcpListener,
    unix_listener: Option<crate::local::LocalIpcListener>,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let unix_listener = match unix_listener {
        Some(listener) => listener,
        None => crate::local::LocalIpcListener::bind(router.kernel_local_socket_path()).map_err(
            |e| crate::runtime::kernel_access::error(format!("bind Unix websocket: {e}")),
        )?,
    };
    let transport_health = router.transport_health_store();
    let event_counter_path = router.kernel_event_counter_path();
    let runtime = Arc::new(KernelTransportRuntime::new_with_persistent_event_ids(
        transport_health,
        event_counter_path,
    )?);
    run_kernel_websocket_server_ready(
        router,
        listener,
        mcp_listener,
        unix_listener,
        runtime,
        local_auth,
        shutdown,
    )
    .await
}

async fn run_kernel_websocket_server_ready<F>(
    router: Arc<CommandRouter>,
    listener: TcpListener,
    mcp_listener: TcpListener,
    unix_listener: crate::local::ipc::LocalIpcListener,
    runtime: Arc<KernelTransportRuntime>,
    local_auth: KernelLocalAuth,
    shutdown: F,
) -> Result<(), DaemonError>
where
    F: Future<Output = ()>,
{
    let transport_health = router.transport_health_store();
    let durable_snapshot_scheduler = router.durable_snapshot_scheduler();
    let local_addr = listener.local_addr().ok().map(|addr| addr.to_string());
    let process_inbound_request_limit = process_inbound_request_limit();
    let inbound_request_admission = InboundRequestAdmission::new(process_inbound_request_limit);
    crate::logging::info_with_fields(
        "daemon.startup",
        "kernel ready for local command",
        serde_json::json!({
            "phase": "runtime_ready",
            "kernel_websocket_addr": local_addr,
            "kernel_local_auth_required": local_auth.required(),
            "kernel_local_auth_mode": local_auth.mode_label(),
            "recent_event_limit": RECENT_EVENT_LIMIT,
            "process_inbound_request_limit": process_inbound_request_limit,
            "connection_inbound_request_limit": CONNECTION_INBOUND_REQUEST_LIMIT,
            "reserved_interactive_requests": RESERVED_INTERACTIVE_REQUESTS,
        }),
    );
    // Row 678: a self-restart is told to the owner; then the kernel watches for the next wedge.
    crate::runtime::kernel_wedge_watchdog::report_self_restart(&router);
    crate::runtime::kernel_wedge_watchdog::start(Arc::clone(&router));
    // Row 682: the kernel's presence source tells its relay link and its owner's other kernels.
    let _kernel_presence = router
        .runtime_state()
        .follow_kernel_presence(router.relay_connection_changes().await);

    tokio::pin!(shutdown);

    let pump_router = Arc::clone(&router);
    // MP-08 / MP-10: maintenance and one agent's settlement cannot hold every
    // provider's already-readable output. Mutations still use the same lanes.
    let (stop_provider_output_pump, provider_output_pump_stopped) =
        tokio::sync::oneshot::channel::<()>();
    let mut provider_output_pump_task = {
        let runtime = router.runtime_state().clone();
        tokio::spawn(async move {
            runtime
                .run_provider_output_pump_until(async {
                    let _ = provider_output_pump_stopped.await;
                })
                .await
        })
    };
    let pump_task = tokio::spawn(async move {
        let pump_state = pump_router.runtime_state();
        let progress = crate::runtime::stall_watchdog::progress_watch(
            "kernel.runtime",
            "transport_pump",
            Duration::from_secs(1),
        );
        let mut maintenance = tokio::task::JoinSet::new();
        let mut next_pass = tokio::time::Instant::now();
        let mut pass_requested = true;
        loop {
            progress.stage("schedule maintenance", Duration::from_secs(1));
            #[cfg(test)]
            pump_state.count_transport_pump_iteration();
            // The independent output pump settles provider actor completion.
            // Idle output polls complete twice a second per run; they must not
            // request another transport maintenance pass for every completion.
            let output_ready_sequence = pump_state.provider_output_ready_sequence();
            let change_sequence = pump_router.transport_runtime_pump_change_sequence();
            let pty_output_sequence = pump_router.pty_output_change_sequence();
            if pass_requested && maintenance.is_empty() {
                let router = Arc::clone(&pump_router);
                // Slow I/O and waits for subordinate services are supervised separately.
                // The join set limits them to one pass and cancels it on shutdown.
                maintenance.spawn(async move {
                    router.pump_transport_runtime().await;
                    let interval_ms = router.transport_runtime_pump_interval_ms(
                        PUMP_INTERVAL_MS,
                        IDLE_PUMP_INTERVAL_MS,
                        crate::session::unix_epoch_ms(),
                    );
                    tokio::time::Instant::now() + Duration::from_millis(interval_ms)
                });
                pass_requested = false;
            }
            let delay = if maintenance.is_empty() {
                next_pass.saturating_duration_since(tokio::time::Instant::now())
            } else {
                Duration::from_millis(PUMP_INTERVAL_MS)
            };
            progress.stage("wait for runtime activity", delay + Duration::from_secs(1));
            tokio::select! {
                Some(result) = maintenance.join_next(), if !maintenance.is_empty() => {
                    next_pass = match result {
                        Ok(next) => next,
                        Err(error) => {
                            crate::logging::error_with_fields(
                                "kernel.runtime",
                                "transport maintenance task failed",
                                serde_json::json!({"error": error.to_string()}),
                            );
                            tokio::time::Instant::now() + Duration::from_millis(PUMP_INTERVAL_MS)
                        }
                    };
                }
                _ = sleep(delay) => pass_requested |= maintenance.is_empty(),
                _ = pump_router.wait_for_transport_runtime_pump_change_after(change_sequence) => pass_requested = true,
                _ = pump_router.wait_for_pty_output_change_after(pty_output_sequence) => pass_requested = true,
                _ = pump_router.wait_for_started_app_refreshes() => pass_requested = true,
                _ = pump_state.wait_for_app_event_wake() => pass_requested = true,
                _ = pump_state.wait_for_app_request() => pump_state.show_app_requests(),
                _ = pump_state.wait_for_provider_output_ready_after(output_ready_sequence) => pass_requested = true,
                // The pass sweeps grants when it starts. While one runs, a holder that
                // exited after that sweep would resolve this wake on every iteration;
                // the next pass sweeps it, so the wake only listens between passes.
                _ = pump_state.wait_for_kernel_access_holder_exit(), if maintenance.is_empty() => pass_requested = true,
            }
        }
    });
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    let app_wake_task = {
        let runtime = router.runtime_state().clone();
        tokio::spawn(async move { runtime.run_app_wake_scheduler().await })
    };
    let finished_task_publisher = {
        let runtime = router.runtime_state().clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let mut durable_snapshot_task = durable_snapshot_scheduler.map(|scheduler| {
        tokio::spawn(scheduler.run(Duration::from_millis(DURABLE_SNAPSHOT_POLL_INTERVAL_MS)))
    });

    // Bind the provider-facing MCP endpoint before allowing durable restart
    // recovery to launch any provider. Recovery can dispatch immediately after
    // a kernel restart; starting it before this listener is bound creates a
    // race where required MCP initialization fails and the provider run is
    // stranded before its first turn.
    let mcp_router = Arc::clone(&router);
    let mcp_task = tokio::spawn(async move {
        let _ =
            crate::transport::mcp_server::run_mcp_http_server_on_listener(mcp_router, mcp_listener)
                .await;
    });
    let (quiescence_shutdown_tx, quiescence_shutdown_rx) = tokio::sync::watch::channel(false);
    let quiescence_task = router
        .runtime_state()
        .spawn_managed_kernel_quiescence(quiescence_shutdown_rx);
    let job_router_port: Arc<dyn crate::runtime::state::JobRouterPort> =
        Arc::clone(&router) as Arc<dyn crate::runtime::state::JobRouterPort>;
    router.runtime_state().bind_job_recovery(&job_router_port);
    let launch_admission_state = router.runtime_state();
    launch_admission_state.sample_provider_turn_pressure(
        &crate::runtime::process_resources::LaunchAdmission::default(),
    );
    let launch_admission_task =
        tokio::spawn(async move { launch_admission_state.run_provider_turn_admission().await });
    #[cfg(unix)]
    router.adopt_handed_over_waiting_tool_calls();
    let _restart_recovery_task = router.runtime_state().spawn_durable_restart_recovery();
    router.runtime_state().resume_file_transfers();
    router.runtime_state().attach_folder_syncs();
    let wake_state = router.runtime_state();
    let wake_scheduler_task =
        tokio::spawn(async move { wake_state.run_agent_wake_scheduler().await });
    let claim_state = router.runtime_state();
    let contended_claim_task =
        tokio::spawn(async move { claim_state.run_contended_claim_retries().await });
    // The runtime state keeps the driver, and the router owns that state: a strong router here
    // would keep both, and the durable store's ownership, alive after the server stops.
    let install_start_router = Arc::downgrade(&router);
    let install_status_router = Arc::downgrade(&router);
    let install_report_router = Arc::downgrade(&router);
    let router_stopped = || DaemonError::LocalTransport {
        operation: "agent_machine_install",
        message: "the kernel stopped; the install resumes when it starts again".into(),
    };
    router.runtime_state().set_agent_install_driver(
        crate::runtime::agent_machine_install::AgentInstallDriver {
            start: Arc::new(move |ticket, context| {
                install_start_router
                    .upgrade()
                    .ok_or_else(router_stopped)?
                    .start_agent_machine_install(ticket, context)
            }),
            status: Arc::new(move |context_id| {
                install_status_router
                    .upgrade()
                    .ok_or_else(router_stopped)?
                    .agent_machine_install_status(context_id)
            }),
            report_stopped: Arc::new(move |ticket| {
                let router = install_report_router.upgrade();
                Box::pin(async move {
                    if let Some(router) = router {
                        router.report_agent_machine_install_stopped(ticket).await;
                    }
                })
            }),
        },
    );
    let machine_notice_state = router.runtime_state();
    let machine_notice_task =
        tokio::spawn(async move { machine_notice_state.run_cloud_machine_notices().await });
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    let device_events_state = router.device_events_state();
    #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
    let device_events_task =
        tokio::spawn(async move { device_events_state.run_device_events().await });
    let person_cards_state = router.runtime_state();
    let person_cards_task =
        tokio::spawn(async move { person_cards_state.run_person_cards().await });
    let messages_watcher_state = router.runtime_state();
    let messages_watcher_task =
        tokio::spawn(async move { messages_watcher_state.run_messages_watcher().await });
    let shell_state = router.runtime_state();
    let shell_notifications_task =
        tokio::spawn(async move { shell_state.run_shell_notifications().await });
    let call_watch_state = router.runtime_state();
    let call_watch_task = tokio::spawn(async move { call_watch_state.run_call_watcher().await });
    let created_peer_router = Arc::clone(&router);
    let created_peer_release_task =
        tokio::spawn(async move { created_peer_router.run_created_peer_release().await });

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                router.runtime_state().mark_shutting_down();
                let _ = quiescence_shutdown_tx.send(true);
                if let Some(task) = quiescence_task {
                    task.abort();
                }
                drop(_restart_recovery_task);
                launch_admission_task.abort();
                wake_scheduler_task.abort();
                contended_claim_task.abort();
                machine_notice_task.abort();
                #[cfg(any(all(target_os = "linux", not(chariox_device_unsupported)), test))]
                device_events_task.abort();
                person_cards_task.abort();
                messages_watcher_task.abort();
                shell_notifications_task.abort();
                call_watch_task.abort();
                created_peer_release_task.abort();
                pump_task.abort();
                crate::shutdown::stage("provider decisions");
                if let Err(error) = router.runtime_state().close_provider_decisions_for_shutdown() {
                    crate::logging::error_with_fields(
                        "daemon.shutdown",
                        "could not withdraw provider decisions during shutdown",
                        serde_json::json!({"error": error.to_string()}),
                    );
                }
                crate::shutdown::stage("provider output pump");
                // Output already taken from a provider must reach history:
                // a hot-reloaded turn continues after it in the new program.
                let _ = stop_provider_output_pump.send(());
                if tokio::time::timeout(
                    PROVIDER_OUTPUT_PUMP_STOP_TIMEOUT,
                    &mut provider_output_pump_task,
                )
                .await
                .is_err()
                {
                    provider_output_pump_task.abort();
                }
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                app_wake_task.abort();
                finished_task_publisher.abort();
                if let Some(task) = durable_snapshot_task.take() {
                    task.abort();
                }
                mcp_task.abort();
                crate::shutdown::stage("subsystem cleanup");
                let _ = router.runtime_state().end_kernel_access_for_shutdown();
                if let Err(error) = router.shutdown_cleanup().await {
                    crate::logging::error_with_fields(
                        "daemon.shutdown",
                        "kernel subsystem cleanup failed",
                        serde_json::json!({"error": error.to_string()}),
                    );
                }
                return Ok(());
            },
            (stream, _) = crate::transport::listener_admission::accept_unix_with_backoff(
                &unix_listener.listener, &transport_health, "kernel Unix websocket",
            ) => {
                let runtime = Arc::clone(&runtime);
                let router = Arc::clone(&router);
                let admission = inbound_request_admission.clone();
                tokio::spawn(unix_access::serve_connection(runtime, router, admission, stream));
            },
            (stream, _) = crate::transport::listener_admission::accept_with_backoff(
                &listener, &transport_health, "kernel websocket",
            ) => {
                let Some(stream) = socket_options::configure(stream) else {
                    continue;
                };
                let runtime = Arc::clone(&runtime);
                let router = Arc::clone(&router);
                let inbound_request_admission = inbound_request_admission.clone();
                let local_auth = local_auth.clone();
                tokio::spawn(async move {
                    let _ = handle_kernel_connection(
                        runtime,
                        router,
                        inbound_request_admission,
                        local_auth,
                        stream,
                    )
                    .await;
                });
            }
        }
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;

#[derive(Debug)]
struct EventWriteCoalescer<T> {
    delay_ms: u64,
    frames: VecDeque<T>,
    ready_at: Option<tokio::time::Instant>,
    last_emitted_at: Option<tokio::time::Instant>,
}

impl<T> EventWriteCoalescer<T> {
    fn new(delay_ms: u64) -> Self {
        Self {
            delay_ms,
            frames: VecDeque::new(),
            ready_at: None,
            last_emitted_at: None,
        }
    }

    fn ready_at(&self) -> Option<tokio::time::Instant> {
        self.ready_at
    }

    fn push_event(&mut self, frame: T, now: tokio::time::Instant) -> Option<T> {
        let window = Duration::from_millis(self.delay_ms);
        if self.frames.is_empty()
            && (self.delay_ms == 0
                || self
                    .last_emitted_at
                    .is_none_or(|last| now.saturating_duration_since(last) >= window))
        {
            self.last_emitted_at = Some(now);
            return Some(frame);
        }
        self.frames.push_back(frame);
        if self.ready_at.is_none() {
            self.ready_at = Some(self.last_emitted_at.unwrap_or(now) + window);
        }
        None
    }

    fn drain_ready(&mut self, now: tokio::time::Instant) -> Vec<T> {
        self.ready_at = None;
        self.last_emitted_at = Some(now);
        self.frames.drain(..).collect()
    }
}

async fn handle_kernel_connection(
    runtime: Arc<KernelTransportRuntime>,
    router: Arc<CommandRouter>,
    inbound_request_admission: InboundRequestAdmission,
    local_auth: KernelLocalAuth,
    stream: tokio::net::TcpStream,
) -> Result<(), DaemonError> {
    let peer_addr = stream.peer_addr().ok();
    let unauthorized_message = local_auth.rejection_message(
        stream
            .local_addr()
            .map(|addr| addr.port())
            .unwrap_or_default(),
        &router.kernel_local_socket_path(),
    );
    let mut local_credential = None;
    let mut agent_holder = None;
    let socket = tokio::time::timeout(
        WEBSOCKET_HANDSHAKE_TIMEOUT,
        accept_hdr_async(
            stream,
            |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                // Browsers reach the kernel through the relay, never over loopback.
                if request.headers().contains_key("origin") {
                    let mut error = ErrorResponse::new(Some("Forbidden".to_string()));
                    *error.status_mut() = StatusCode::FORBIDDEN;
                    return Err(error);
                }
                if request
                    .headers()
                    .contains_key(unix_access::ACCESS_JOB_HEADER)
                {
                    let mut error = ErrorResponse::new(Some(
                        "Access job credentials work over the local Unix socket only".to_string(),
                    ));
                    *error.status_mut() = StatusCode::FORBIDDEN;
                    return Err(error);
                }
                let authorization = request.headers().get("authorization");
                if peer_addr.is_some_and(|address| address.ip().is_loopback()) {
                    agent_holder = authorization
                        .and_then(|header| header.to_str().ok())
                        .and_then(|authorization| agent_cli::admit(&router, authorization));
                    if agent_holder.is_some() {
                        return Ok(response);
                    }
                }
                let Some(credential) = local_auth.admit(authorization) else {
                    local_auth.record(
                        if request.headers().contains_key("authorization") {
                            local_auth::KernelLocalCredential::Wrong
                        } else {
                            local_auth::KernelLocalCredential::Missing
                        },
                        peer_addr,
                    );
                    let mut error = ErrorResponse::new(Some(unauthorized_message.clone()));
                    *error.status_mut() = StatusCode::UNAUTHORIZED;
                    return Err(error);
                };
                local_credential = Some(credential);
                Ok(response)
            },
        ),
    )
    .await
    .map_err(|_| DaemonError::LocalTransport {
        operation: "accept kernel websocket handshake",
        message: "timed out waiting for websocket upgrade request".to_string(),
    })?
    .map_err(|error| DaemonError::LocalTransport {
        operation: "accept kernel websocket handshake",
        message: error.to_string(),
    })?;
    if let Some(credential) = local_credential {
        local_auth.record(credential, peer_addr);
    }
    let connection_class = local_credential.map_or(
        KernelConnectionClass::KernelAgent,
        local_auth::KernelLocalCredential::connection_class,
    );
    serve_kernel_socket(
        runtime,
        router,
        inbound_request_admission,
        socket,
        connection_class,
        None,
        None,
        agent_holder,
        peer_addr.is_some_and(|address| address.ip().is_loopback()),
    )
    .await
}

// MP-08/MP-10/MP-11: socket fixtures supply an already admitted terminal;
// routing, reply serialization, queues and cleanup remain production paths.
#[cfg(test)]
pub(crate) async fn serve_admitted_test_socket<S>(
    router: Arc<CommandRouter>,
    socket: tokio_tungstenite::WebSocketStream<S>,
) -> Result<(), DaemonError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
    serve_kernel_socket(
        runtime,
        router,
        InboundRequestAdmission::new(process_inbound_request_limit()),
        socket,
        KernelConnectionClass::Terminal,
        None,
        None,
        None,
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_kernel_socket<S>(
    runtime: Arc<KernelTransportRuntime>,
    router: Arc<CommandRouter>,
    inbound_request_admission: InboundRequestAdmission,
    socket: tokio_tungstenite::WebSocketStream<S>,
    connection_class: KernelConnectionClass,
    peer: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
    access_job_token: Option<zeroize::Zeroizing<String>>,
    agent_holder: Option<agent_cli::Holder>,
    same_computer: bool,
) -> Result<(), DaemonError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let bound_grant: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    runtime.transport_health.record_connection_opened();
    let _connection_guard = TransportConnectionGuard {
        transport_health: runtime.transport_health.clone(),
    };
    let (queue_capacity, write_delay_ms) = router.kernel_websocket_connection_config();

    let (mut writer, mut reader) = socket.split();
    let (priority_tx, mut priority_rx) = mpsc::channel::<KernelOutgoingFrame>(queue_capacity);
    let (event_tx, mut event_rx) = mpsc::channel::<KernelOutgoingFrame>(queue_capacity);
    let outgoing_tx = KernelOutgoingSender::new(priority_tx, event_tx);
    let (close_tx, mut close_rx) = mpsc::unbounded_channel::<ConnectionCloseCommand>();
    let (pong_tx, mut pong_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let close_requested = Arc::new(AtomicBool::new(false));
    let connection_inbound_request_permits =
        Arc::new(Semaphore::new(CONNECTION_INBOUND_REQUEST_LIMIT));
    let connection_state = Arc::new(Mutex::new(ConnectionState {
        same_computer,
        local_terminal_id: format!("{:032x}", rand::random::<u128>()),
        terminal_lifetime: Default::default(),
        browser_terminal_contexts: Default::default(),
        subscription: None,
        watch_task: None,
        resource_watch: None,
        outside_wait_requests: Default::default(),
        local_owner_cloud_bootstrap_requests: Default::default(),
    }));

    let outbound = outbound::OutboundBoundary::new(
        router.runtime_state(),
        peer.clone(),
        access_job_token.clone(),
        bound_grant.clone(),
        connection_state.clone(),
    );
    let writer_task = tokio::spawn(async move {
        let mut transport_ping =
            tokio::time::interval(Duration::from_millis(WEBSOCKET_PING_INTERVAL_MS));
        transport_ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut event_write_coalescer = EventWriteCoalescer::new(write_delay_ms);
        'writer_loop: loop {
            if let Some(ready_at) = event_write_coalescer.ready_at() {
                tokio::select! {
                    biased;
                    Some(command) = close_rx.recv() => {
                        let _ = outbound.send(&mut writer, outbound::Payload::Control(Message::Close(Some(CloseFrame {
                            code: CloseCode::Policy,
                            reason: command.reason.into(),
                        })))).await;
                        break;
                    }
                    Some(payload) = pong_rx.recv() => {
                        if !outbound.send(&mut writer, outbound::Payload::Control(Message::Pong(payload.into()))).await {
                            break;
                        }
                    }
                    _ = transport_ping.tick() => {
                        if !outbound.send(&mut writer, outbound::Payload::Control(Message::Ping(Vec::new().into()))).await {
                            break;
                        }
                    }
                    Some(frame) = priority_rx.recv() => {
                        if !outbound.send(&mut writer, outbound::Payload::Frame(frame)).await {
                            break;
                        }
                    }
                    _ = tokio::time::sleep_until(ready_at) => {
                        for frame in event_write_coalescer.drain_ready(tokio::time::Instant::now()) {
                            if !outbound.send(&mut writer, outbound::Payload::Frame(frame)).await {
                                break 'writer_loop;
                            }
                        }
                    }
                    Some(frame) = event_rx.recv() => {
                        if let Some(frame) = event_write_coalescer.push_event(frame, tokio::time::Instant::now()) {
                            if !outbound.send(&mut writer, outbound::Payload::Frame(frame)).await {
                                break;
                            }
                        }
                    }
                    else => break,
                }
                continue;
            }

            tokio::select! {
                biased;
                Some(command) = close_rx.recv() => {
                    let _ = outbound.send(&mut writer, outbound::Payload::Control(Message::Close(Some(CloseFrame {
                        code: CloseCode::Policy,
                        reason: command.reason.into(),
                    })))).await;
                    break;
                }
                Some(payload) = pong_rx.recv() => {
                    if !outbound.send(&mut writer, outbound::Payload::Control(Message::Pong(payload.into()))).await {
                        break;
                    }
                }
                _ = transport_ping.tick() => {
                    if !outbound.send(&mut writer, outbound::Payload::Control(Message::Ping(Vec::new().into()))).await {
                        break;
                    }
                }
                Some(frame) = priority_rx.recv() => {
                    if !outbound.send(&mut writer, outbound::Payload::Frame(frame)).await {
                        break;
                    }
                }
                Some(frame) = event_rx.recv() => {
                    let Some(frame) = event_write_coalescer.push_event(frame, tokio::time::Instant::now()) else {
                        continue;
                    };
                    if !outbound.send(&mut writer, outbound::Payload::Frame(frame)).await {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    let mut read_error = None;
    let watch_access = peer.is_some() || agent_holder.is_some();
    let access_ended_notify = router.runtime_state().kernel_access_ended_notify();
    // Coarse safety net for time-based grant/sudo expiry and agent-holder liveness;
    // revocations wake immediately via `access_ended_notify` and peer exits wake
    // immediately via `peer_exit` (Linux pidfd).
    let mut access_tick = tokio::time::interval(Duration::from_secs(1));
    access_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    access_tick.tick().await;
    let peer_exit = async {
        if let Some(peer) = peer.as_ref() {
            peer.wait_for_exit().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(peer_exit);
    let mut peer_exited = false;
    loop {
        let access_ended = access_ended_notify.notified();
        tokio::pin!(access_ended);
        if watch_access {
            access_ended.as_mut().enable();
        }
        let message_result = tokio::select! {
            message = reader.next() => match message { Some(message) => message, None => break },
            _ = async {
                tokio::select! {
                    _ = &mut access_ended => {}
                    _ = &mut peer_exit, if peer.is_some() && !peer_exited => {
                        peer_exited = true;
                    }
                    _ = access_tick.tick() => {}
                }
            }, if watch_access => {
                if agent_holder.as_ref().is_some_and(|holder| holder.live(&router).is_none()) {
                    break;
                }
                if peer.is_some() {
                    let state = router.runtime_state();
                    state.pump_kernel_access();
                    if !unix_access::delivery_live(
                        &state,
                        peer.as_ref(),
                        access_job_token.as_deref().map(String::as_str),
                        &bound_grant,
                    )
                        && connection_state.lock().await.outside_wait_requests.is_empty() { break; }
                }
                continue;
            }
        };
        let message = match message_result {
            Ok(message) => message,
            Err(error) => {
                read_error = Some(DaemonError::LocalTransport {
                    operation: "read kernel websocket frame",
                    message: error.to_string(),
                });
                break;
            }
        };

        match message {
            Message::Text(payload) => {
                handle_incoming_payload(
                    IncomingConnection {
                        runtime: &runtime,
                        router: &router,
                        connection_state: &connection_state,
                        inbound_request_admission: &inbound_request_admission,
                        connection_inbound_request_permits: &connection_inbound_request_permits,
                        outgoing_tx: &outgoing_tx,
                        close_tx: &close_tx,
                        close_requested: &close_requested,
                        connection_class,
                        peer: peer.as_ref(),
                        access_job_token: access_job_token.as_deref().map(String::as_str),
                        agent_holder: agent_holder.as_ref(),
                        bound_grant: &bound_grant,
                    },
                    payload.as_bytes(),
                )
                .await;
            }
            Message::Binary(payload) => {
                handle_incoming_payload(
                    IncomingConnection {
                        runtime: &runtime,
                        router: &router,
                        connection_state: &connection_state,
                        inbound_request_admission: &inbound_request_admission,
                        connection_inbound_request_permits: &connection_inbound_request_permits,
                        outgoing_tx: &outgoing_tx,
                        close_tx: &close_tx,
                        close_requested: &close_requested,
                        connection_class,
                        peer: peer.as_ref(),
                        access_job_token: access_job_token.as_deref().map(String::as_str),
                        agent_holder: agent_holder.as_ref(),
                        bound_grant: &bound_grant,
                    },
                    &payload,
                )
                .await;
            }
            Message::Ping(payload) => {
                let _ = pong_tx.send(payload.to_vec());
            }
            Message::Close(_) => break,
            Message::Pong(_) => {
                record_connection_subscription_heartbeat(&router, &connection_state).await;
            }
            Message::Frame(_) => {}
        }
    }

    connection_state.lock().await.terminal_lifetime.cancel();
    {
        let mut state = connection_state.lock().await;
        state.resource_watch = None;
        if let Some(task) = state.watch_task.take() {
            task.abort();
        }
        if let Some(subscription) = state.subscription.take() {
            runtime.transport_health.record_subscription_closed();
            drop(state);
            detach_connection_subscription(&router, subscription).await;
        }
    }
    disconnect_browser_terminal(&connection_state).await;
    writer_task.abort();

    if let Some(error) = read_error {
        return Err(error);
    }

    Ok(())
}

async fn detach_connection_subscription(
    router: &Arc<CommandRouter>,
    subscription: KernelSubscription,
) {
    if subscription.subscription_scope != KernelSubscriptionScope::Session {
        return;
    }
    match router
        .detach_terminal_attachment(&subscription.attachment_id)
        .await
    {
        Ok(attachment) => {
            crate::logging::info_with_fields(
                "daemon.runtime_transport",
                "detached terminal attachment after websocket close",
                serde_json::json!({
                    "session_id": attachment.session_id(),
                    "attachment_id": attachment.id(),
                }),
            );
        }
        Err(DaemonError::AttachmentNotFound { .. }) => {}
        Err(error) => {
            crate::logging::warn_with_fields(
                "daemon.runtime_transport",
                "failed detaching terminal attachment after websocket close",
                serde_json::json!({
                    "session_id": subscription.session_id,
                    "attachment_id": subscription.attachment_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

async fn record_connection_subscription_heartbeat(
    router: &Arc<CommandRouter>,
    connection_state: &Arc<Mutex<ConnectionState>>,
) {
    let subscription = {
        let state = connection_state.lock().await;
        state.subscription.clone()
    };
    let Some(subscription) = subscription else {
        return;
    };
    if subscription.subscription_scope != KernelSubscriptionScope::Session {
        return;
    }
    if let Err(error) = router
        .renew_terminal_attachment_lease(
            &subscription.session_id,
            &subscription.attachment_id,
            crate::session::unix_epoch_ms(),
        )
        .await
    {
        crate::logging::warn_with_fields(
            "daemon.runtime_transport",
            "failed recording terminal attachment heartbeat",
            serde_json::json!({
                "session_id": subscription.session_id,
                "attachment_id": subscription.attachment_id,
                "error": error.to_string(),
            }),
        );
    }
}

/// Builds the error reply for a frame that failed typed decoding. When the
/// payload is still a JSON object carrying a `request_id` (e.g. a request whose
/// `LocalDaemonRequest` body is malformed or names an unknown variant), the reply
/// echoes that id so the client can reject the pending request instead of
/// waiting for its own timeout.
fn incoming_frame_decode_error(payload: &[u8], error: &serde_json::Error) -> KernelOutgoingFrame {
    let frame = serde_json::from_slice::<Value>(payload).ok();
    let request_id = frame
        .as_ref()
        .and_then(|value| value.get("request_id")?.as_str().map(str::to_owned));
    let body = frame.as_ref().and_then(|value| {
        (value.get("type")?.as_str()? == "request")
            .then(|| value.get("request"))
            .flatten()
    });
    let (request_id, code, message) = match request_id {
        Some(request_id) => (
            request_id,
            "invalid_request",
            crate::transport::request_decode_error::message(
                crate::transport::request_decode_error::DECODE_PREFIX,
                error,
                body,
            ),
        ),
        None => (
            "unknown".to_string(),
            "invalid_frame",
            crate::transport::request_decode_error::message(
                "invalid kernel transport payload",
                error,
                None,
            ),
        ),
    };
    KernelOutgoingFrame::Response {
        kernel: None,
        request_id,
        response: Box::new(None),
        error: Some(KernelTransportError {
            code: code.to_string(),
            message,
            retryable: false,
        }),
    }
}

/// Ends the connection's browser actors: dropping their leases disconnects each one.
async fn disconnect_browser_terminal(connection: &Mutex<ConnectionState>) {
    let contexts = {
        let mut state = connection.lock().await;
        state.terminal_lifetime.cancel();
        std::mem::take(&mut state.browser_terminal_contexts)
    };
    drop(contexts);
}

struct IncomingConnection<'a> {
    runtime: &'a Arc<KernelTransportRuntime>,
    router: &'a Arc<CommandRouter>,
    connection_state: &'a Arc<Mutex<ConnectionState>>,
    inbound_request_admission: &'a InboundRequestAdmission,
    connection_inbound_request_permits: &'a Arc<Semaphore>,
    outgoing_tx: &'a KernelOutgoingSender,
    close_tx: &'a mpsc::UnboundedSender<ConnectionCloseCommand>,
    close_requested: &'a Arc<AtomicBool>,
    connection_class: KernelConnectionClass,
    peer: Option<&'a crate::runtime::kernel_access::process::ProcessIdentity>,
    access_job_token: Option<&'a str>,
    agent_holder: Option<&'a agent_cli::Holder>,
    bound_grant: &'a Arc<std::sync::Mutex<Option<String>>>,
}

async fn handle_incoming_payload(connection: IncomingConnection<'_>, payload: &[u8]) {
    let IncomingConnection {
        runtime,
        router,
        connection_state,
        inbound_request_admission,
        connection_inbound_request_permits,
        outgoing_tx,
        close_tx,
        close_requested,
        connection_class,
        peer,
        agent_holder,
        ..
    } = connection;

    // A connection closing for backpressure can no longer receive responses;
    // its pipelined frames would only hold shared admission capacity.
    if close_requested.load(Ordering::SeqCst) {
        return;
    }

    let agent_live = match agent_holder {
        Some(holder) => match holder.live(router) {
            Some(live) => Some(live),
            None => {
                let _ = close_tx.send(ConnectionCloseCommand {
                    reason: "agent CLI credential expired".into(),
                });
                return;
            }
        },
        None => None,
    };

    let frame = match serde_json::from_slice::<KernelIncomingFrame>(payload) {
        Ok(mut frame) => {
            // Records name the kernel they come from by its id: that is this kernel, not another.
            let local_id = router.local_daemon_id();
            match &mut frame {
                KernelIncomingFrame::Request { kernel, .. } => {
                    if matches!(kernel, Some(crate::local::KernelTarget::One(name)) if *name == local_id)
                    {
                        *kernel = None;
                    }
                }
                KernelIncomingFrame::Subscribe { kernel, .. } => {
                    if kernel.as_deref() == Some(local_id.as_str()) {
                        *kernel = None;
                    }
                }
                KernelIncomingFrame::Unsubscribe { .. } => {}
            }
            frame
        }
        Err(error) => {
            let _ = try_send_outgoing_frame(
                outgoing_tx,
                close_tx,
                close_requested,
                &runtime.transport_health,
                incoming_frame_decode_error(payload, &error),
                None,
                None,
            );
            return;
        }
    };

    let external_caller = if let Some(peer) = peer {
        match unix_access::admit_frame(&connection, peer, &frame).await {
            Ok(caller) => Some(caller),
            Err(()) => return,
        }
    } else {
        None
    };
    let connection_class = if let Some(caller) = external_caller.as_ref() {
        caller
            .connection_class
            .unwrap_or(KernelConnectionClass::Unauthenticated)
    } else {
        connection_class
    };
    match frame {
        KernelIncomingFrame::Request {
            request_id,
            command_id,
            causation_id,
            correlation_id,
            kernel,
            request,
        } => {
            runtime.transport_health.record_incoming_request();
            let route = match (kernel, &request) {
                (Some(target), _) => Some(unix_access::GatewayRoute::Forward {
                    target,
                    request: Box::new(request.clone()),
                }),
                // A terminal's listing is answered by the router like any request.
                (None, crate::local::LocalDaemonRequest::ListGatewayKernels(_))
                    if external_caller.is_some() =>
                {
                    Some(unix_access::GatewayRoute::List)
                }
                (None, _) => None,
            };
            if let Some(route) = route {
                let gateway_caller = match (external_caller.as_ref(), agent_live.as_ref()) {
                    (Some(caller), _) => Ok(caller.clone()),
                    (None, Some(live)) => {
                        let forwarded_request = match &route {
                            unix_access::GatewayRoute::Forward { request, .. } => {
                                Some(request.as_ref())
                            }
                            unix_access::GatewayRoute::List => None,
                        };
                        live.gateway_caller(router, forwarded_request).await
                    }
                    (None, None) => Err(KernelTransportError {
                        code: "kernel_not_available".into(),
                        message: KERNEL_ROUTING_ACCESS_REQUIRED.into(),
                        retryable: false,
                    }),
                };
                match gateway_caller {
                    Ok(caller) => unix_access::serve_gateway(
                        &connection,
                        &caller,
                        request_id,
                        command_id,
                        route,
                    ),
                    Err(error) => {
                        let _ = try_send_outgoing_frame(
                            outgoing_tx,
                            close_tx,
                            close_requested,
                            &runtime.transport_health,
                            KernelOutgoingFrame::Response {
                                kernel: None,
                                request_id,
                                response: Box::new(None),
                                error: Some(error),
                            },
                            None,
                            None,
                        );
                    }
                }
                return;
            }
            let external_caller_id = external_caller
                .as_ref()
                .map(|caller| caller.caller_id.clone());
            let caller = match (external_caller, &agent_live) {
                (Some(caller), _) => caller,
                (None, Some(live)) => live.caller(),
                (None, None) if connection_class == KernelConnectionClass::Terminal => {
                    let connection_id = connection_state.lock().await.local_terminal_id.clone();
                    router
                        .local_terminal_caller(KernelCommandSource::LocalCli, &connection_id)
                        .await
                }
                (None, None) => {
                    router
                        .local_command_caller(KernelCommandSource::LocalCli, connection_class)
                        .await
                }
            };
            let has_explicit_command_id = command_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty());
            let mut command = KernelCommand::from_local_request_with_caller(
                command_id.unwrap_or_else(|| request_id.clone()),
                if peer.is_some() {
                    KernelCommandSource::LocalIpc
                } else {
                    KernelCommandSource::LocalCli
                },
                caller,
                correlation_id.clone(),
                causation_id.clone(),
                &request,
            );
            // An owner's agent acts as the owner's agent whichever way its shell reaches this
            // kernel (row 1162): over the Unix socket as its run's reach, or with its run's CLI
            // credential. Both are judged like its `chariox_kernel_request` tool: the reach
            // refusal list, then Room admission.
            let reach = match (&external_caller_id, &agent_live) {
                (Some(caller_id), _) => router.runtime_state().reach_for_id(caller_id),
                (None, Some(live)) => live
                    .run()
                    .and_then(|run| router.runtime_state().reach_caller_for_run(run.id()).ok()),
                (None, None) => None,
            };
            if let Some(reach) = &reach {
                if agent_live.is_some() {
                    if let Err(error) = router
                        .runtime_state()
                        .authorize_reach_request_policy(&reach.id, &request)
                    {
                        let _ = try_send_outgoing_frame(
                            outgoing_tx,
                            close_tx,
                            close_requested,
                            &runtime.transport_health,
                            agent_cli::refusal(request_id, &error),
                            None,
                            None,
                        );
                        return;
                    }
                }
                router
                    .runtime_state()
                    .act_as_owner_agent(reach, &mut command, &request);
            } else if let Some(live) = &agent_live {
                command.provider_run_id = live.run().map(|run| run.id().to_string());
                let targeted_session = command.session_id.clone().or_else(|| {
                    command
                        .attachment_id
                        .as_deref()
                        .and_then(|id| router.session_id_for_attachment_access(id))
                });
                let outside = targeted_session.is_some_and(|session| session != live.session_id())
                    && !live
                        .run()
                        .is_some_and(|run| agent_cli::permits_peer_request(router, run, &request));
                if outside || live.outside_job_room(router, &request).await {
                    let _ = try_send_outgoing_frame(
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        &runtime.transport_health,
                        agent_cli::room_refusal(request_id),
                        None,
                        None,
                    );
                    return;
                }
            }
            if let crate::local::LocalDaemonRequest::WatchKernelResources(watch) = request {
                let inbox = {
                    let state = connection_state.lock().await;
                    state
                        .resource_watch
                        .as_ref()
                        .filter(|(sub_id, _)| sub_id == &watch.subscription_request_id)
                        .map(|(_, inbox)| (inbox.clone(), state.same_computer))
                };
                let Some((inbox, same_computer)) = inbox else {
                    let _ = try_send_outgoing_frame(
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        &runtime.transport_health,
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(None),
                            error: Some(KernelTransportError {
                                code: "kernel_resources_subscription_required".into(),
                                message:
                                    "open a kernel_resources subscription with this id, then watch"
                                        .into(),
                                retryable: false,
                            }),
                        },
                        None,
                        None,
                    );
                    return;
                };
                let permit = match inbound_request_admission
                    .try_acquire(connection_inbound_request_permits, &command.priority)
                {
                    Ok(permit) => permit,
                    Err(error) => {
                        runtime.transport_health.record_inbound_overload_rejection();
                        let _ = try_send_outgoing_frame(
                            outgoing_tx,
                            close_tx,
                            close_requested,
                            &runtime.transport_health,
                            KernelOutgoingFrame::Response {
                                kernel: None,
                                request_id,
                                response: Box::new(None),
                                error: Some(KernelTransportError {
                                    code: "kernel_request_overloaded".to_string(),
                                    message: format!(
                                        "kernel request admission queue overloaded: {error}"
                                    ),
                                    retryable: true,
                                }),
                            },
                            None,
                            None,
                        );
                        return;
                    }
                };
                let runtime = Arc::clone(runtime);
                let outgoing_tx = outgoing_tx.clone();
                let close_tx = close_tx.clone();
                let close_requested = Arc::clone(close_requested);
                let caller = command.caller;
                tokio::spawn(async move {
                    let _permit = permit;
                    let outgoing = match crate::transport::kernel_resource_feed::submit_watch_set_with_locality(
                        &inbox,
                        watch.watches,
                        caller,
                        same_computer,
                    )
                    .await
                    {
                        Ok(refused) => KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(Some(
                                serde_json::to_value(
                                    crate::local::LocalDaemonResponse::KernelResourcesWatched {
                                        refused,
                                    },
                                )
                                .unwrap_or(Value::Null),
                            )),
                            error: None,
                        },
                        Err(error) => KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(None),
                            error: Some(map_kernel_error(&error)),
                        },
                    };
                    let _ = try_send_outgoing_frame(
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        &runtime.transport_health,
                        outgoing,
                        None,
                        None,
                    );
                });
                return;
            }
            {
                let connection = connection_state.lock().await;
                command.terminal_lifetime = Some(connection.terminal_lifetime.clone());
                command.same_computer = connection.same_computer;
            }
            if peer.is_some()
                && command
                    .caller
                    .caller_id
                    .starts_with("local-owner-cloud-bootstrap:")
            {
                connection_state
                    .lock()
                    .await
                    .local_owner_cloud_bootstrap_requests
                    .insert(request_id.clone());
            }
            if peer.is_some() && matches!(&request, crate::local::LocalDaemonRequest::WaitEvents(_))
            {
                connection_state.lock().await.outside_wait_requests.insert(
                    request_id.clone(),
                    router.runtime_state().track_outside_wait(),
                );
            }
            if let Ok(context) = router
                .runtime_state()
                .kernel_browser_terminal_context(&command)
            {
                let lease = router
                    .runtime_state()
                    .kernel_browser_terminal_lease(&context);
                connection_state
                    .lock()
                    .await
                    .browser_terminal_contexts
                    .entry(context)
                    .or_insert(lease);
            }
            // Unix admission above checks current peer/grant authority before
            // any receipt lookup. Reconnects and separate CLI subprocesses under
            // that same grant share a reservation; another user or grant has a
            // separate command scope. Non-Unix external agents also get their
            // own caller-scoped namespace (never `local:`) and exact caller-bound
            // fingerprint, gated on live authorization before lookup and after wait.
            let is_external_agent = connection_class == KernelConnectionClass::ExternalAgent;
            let cache_command_id = peer.map_or_else(
                || match &agent_live {
                    Some(live) => format!("{}:{}", live.cache_scope(), command.command_id),
                    None if is_external_agent => serde_json::json!([
                        "external-agent-command",
                        command.caller.caller_id,
                        command.command_id,
                    ])
                    .to_string(),
                    None => format!("local:{}", command.command_id),
                },
                |peer| unix_access::command_cache_id(peer, &command),
            );
            let browser_revision = match router
                .runtime_state()
                .kernel_browser_receipt_revision(&command, &request)
            {
                Ok(revision) => revision,
                Err(error) => {
                    let _ = try_send_outgoing_frame(
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        &runtime.transport_health,
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(None),
                            error: Some(map_kernel_error(&error)),
                        },
                        command.session_id.as_deref(),
                        command.attachment_id.as_deref(),
                    );
                    return;
                }
            };
            let use_external_agent_ledger = (peer.is_some() || is_external_agent)
                && has_explicit_command_id
                && (peer.is_some() || !command.caller.caller_id.trim().is_empty())
                && request_is_cacheable(&request);
            if use_external_agent_ledger {
                let fingerprint = CommandFingerprint::for_app_control(&command, &request)
                    .with_browser_protection_revision(browser_revision);
                if let Err(error) = router.authorize_cached_replay(&command, &request).await {
                    let transport_error = if peer.is_some() {
                        unix_access::access_transport_error(&error)
                    } else {
                        map_kernel_error(&error)
                    };
                    let _ = try_send_outgoing_frame(
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        &runtime.transport_health,
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(None),
                            error: Some(transport_error),
                        },
                        command.session_id.as_deref(),
                        command.attachment_id.as_deref(),
                    );
                    return;
                }
                let permit = match inbound_request_admission
                    .try_acquire(connection_inbound_request_permits, &command.priority)
                {
                    Ok(permit) => permit,
                    Err(error) => {
                        runtime.transport_health.record_inbound_overload_rejection();
                        let _ = try_send_outgoing_frame(
                            outgoing_tx,
                            close_tx,
                            close_requested,
                            &runtime.transport_health,
                            KernelOutgoingFrame::Response {
                                kernel: None,
                                request_id,
                                response: Box::new(None),
                                error: Some(KernelTransportError {
                                    code: "kernel_request_overloaded".to_string(),
                                    message: format!(
                                        "kernel request admission queue overloaded: {error}"
                                    ),
                                    retryable: true,
                                }),
                            },
                            command.session_id.as_deref(),
                            command.attachment_id.as_deref(),
                        );
                        return;
                    }
                };
                if !crate::runtime::command_latency::is_quiet_success_command_type(
                    &command.command_type,
                ) {
                    crate::logging::info_with_fields(
                        "daemon.runtime_transport",
                        "kernel command accepted",
                        serde_json::json!({
                            "request_id": request_id,
                            "command_id": command.command_id,
                            "command_type": command.command_type,
                            "correlation_id": command.correlation_id,
                            "priority": format!("{:?}", command.priority),
                            "session_id": command.session_id,
                            "attachment_id": command.attachment_id,
                            "agent_id": command.agent_id,
                            "connection_class": connection_class,
                        }),
                    );
                }
                let runtime = Arc::clone(runtime);
                let router = Arc::clone(router);
                let outgoing_tx = outgoing_tx.clone();
                let close_tx = close_tx.clone();
                let close_requested = Arc::clone(close_requested);
                let reach_unlock_wait = reach.as_ref().map(|reach| reach.id.clone());
                let replay_command = command.clone();
                let replay_request = Box::new(request.clone());
                let replay_peer = peer.cloned();
                let replay_job_token = connection.access_job_token.map(str::to_owned);
                let replay_bound_grant = Arc::clone(connection.bound_grant);
                let replay_agent_holder = agent_holder.cloned();
                // Reserve send-now order on arrival before spawning so two messages on one
                // connection cannot swap across the async disk reservation (row 1770).
                let turn = crate::transport::relay_client::send_now_key(&request)
                    .map(|key| runtime.send_order.reserve_payload(key));
                tokio::spawn(async move {
                    use crate::runtime::kernel_gateway::ledger::{Failure, Settled};
                    let _permit = permit;
                    let session_id = command.session_id.clone();
                    let attachment_id = command.attachment_id.clone();
                    let ran_fresh = std::sync::atomic::AtomicBool::new(false);
                    let display_event_failed = std::sync::atomic::AtomicBool::new(false);
                    let mut turn = turn;
                    let settled = runtime
                        .external_agent_ledger
                        .run_local(&cache_command_id, fingerprint, async {
                            ran_fresh.store(true, std::sync::atomic::Ordering::Release);
                            let reach_ready = if let Some(reach_id) = reach_unlock_wait {
                                router
                                    .runtime_state()
                                    .wait_and_authorize_reach(&reach_id, &request, false)
                                    .await
                            } else {
                                Ok(())
                            };
                            let response = match reach_ready {
                                Ok(()) => {
                                    let turn = match turn.take() {
                                        Some(turn) => turn.enter(false).await,
                                        None => None,
                                    };
                                    crate::transport::relay_client::serve_holding(
                                        turn,
                                        Box::pin(router.dispatch(command, request)),
                                    )
                                    .await
                                }
                                Err(error) => Err(error),
                            };
                            match response {
                                Ok(response) => {
                                    let mut value =
                                        serde_json::to_value(response).unwrap_or(Value::Null);
                                    if let Some((_, _, event)) =
                                        crate::transport::kernel_browser_display::take_display_event(
                                            &mut value,
                                        )
                                    {
                                        if !try_send_outgoing_frame(
                                            &outgoing_tx,
                                            &close_tx,
                                            &close_requested,
                                            &runtime.transport_health,
                                            KernelOutgoingFrame::Event {
                                                kernel: None,
                                                event_id: 0,
                                                event: Box::new(event),
                                            },
                                            None,
                                            None,
                                        ) {
                                            display_event_failed.store(
                                                true,
                                                std::sync::atomic::Ordering::Release,
                                            );
                                        }
                                    }
                                    Ok(value)
                                }
                                Err(error) => {
                                    let err = if replay_peer.is_some() {
                                        unix_access::access_transport_error(&error)
                                    } else {
                                        map_kernel_error(&error)
                                    };
                                    Err(Failure {
                                        code: err.code,
                                        message: err.message,
                                        retryable: err.retryable,
                                    })
                                }
                            }
                        })
                        .await;
                    if display_event_failed.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    let replay_error = if !ran_fresh.load(std::sync::atomic::Ordering::Acquire)
                        && matches!(settled, Settled::Done(_))
                    {
                        let replay_state = router.runtime_state();
                        if replay_peer.is_some()
                            && !unix_access::delivery_live(
                                &replay_state,
                                replay_peer.as_ref(),
                                replay_job_token.as_deref(),
                                &replay_bound_grant,
                            )
                        {
                            Some(crate::runtime::kernel_access::Refusal::Ended.transport_error())
                        } else if let Some(holder) = replay_agent_holder.as_ref() {
                            match holder.live(&router) {
                                None => Some(
                                    crate::runtime::kernel_access::Refusal::Ended.transport_error(),
                                ),
                                Some(live)
                                    if live.outside_job_room(&router, &replay_request).await =>
                                {
                                    Some(KernelTransportError {
                                        code: "kernel_access_denied".into(),
                                        message:
                                            "This agent CLI credential is scoped to its own Room."
                                                .into(),
                                        retryable: false,
                                    })
                                }
                                Some(_) => None,
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let (response, error) = if let Some(error) = replay_error {
                        (Box::new(None), Some(error))
                    } else if !ran_fresh.load(std::sync::atomic::Ordering::Acquire)
                        && matches!(settled, Settled::Done(_))
                    {
                        let replay_state = router.runtime_state();
                        if let Err(error) = router
                            .authorize_cached_replay(&replay_command, &replay_request)
                            .await
                        {
                            let transport_error = if replay_peer.is_some() {
                                unix_access::access_transport_error(&error)
                            } else {
                                map_kernel_error(&error)
                            };
                            (Box::new(None), Some(transport_error))
                        } else if let Err(error) = replay_state
                            .validate_kernel_browser_receipt(
                                &replay_command,
                                &replay_request,
                                browser_revision,
                            )
                            .await
                        {
                            (Box::new(None), Some(map_kernel_error(&error)))
                        } else {
                            match settled {
                                Settled::Done(Ok(value)) => (Box::new(Some(value)), None),
                                Settled::Done(Err(failure)) => (
                                    Box::new(None),
                                    Some(KernelTransportError {
                                        code: failure.code,
                                        message: failure.message,
                                        retryable: failure.retryable,
                                    }),
                                ),
                                _ => unreachable!(),
                            }
                        }
                    } else {
                        match settled {
                            Settled::Done(Ok(value)) => (Box::new(Some(value)), None),
                            Settled::Done(Err(failure)) => (
                                Box::new(None),
                                Some(KernelTransportError {
                                    code: failure.code,
                                    message: failure.message,
                                    retryable: failure.retryable,
                                }),
                            ),
                            Settled::OutcomeUnknown => (
                                Box::new(None),
                                Some(KernelTransportError {
                                    code: "kernel_outcome_unknown".to_string(),
                                    message: "This request may or may not have run on this kernel. Check its state before asking again; it is not run a second time.".to_string(),
                                    retryable: false,
                                }),
                            ),
                            Settled::Conflict(detail) => {
                                runtime.transport_health.record_duplicate_command_conflict();
                                (
                                    Box::new(None),
                                    Some(KernelTransportError {
                                        code: "duplicate_command_conflict".to_string(),
                                        message: detail.format_message(&replay_command.command_id),
                                        retryable: false,
                                    }),
                                )
                            }
                            Settled::Unavailable(reason) => (
                                Box::new(None),
                                Some(KernelTransportError {
                                    code: "ledger_unavailable".to_string(),
                                    message: reason,
                                    retryable: true,
                                }),
                            ),
                        }
                    };
                    let _ = try_send_outgoing_frame(
                        &outgoing_tx,
                        &close_tx,
                        &close_requested,
                        &runtime.transport_health,
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response,
                            error,
                        },
                        session_id.as_deref(),
                        attachment_id.as_deref(),
                    );
                });
                return;
            }
            let fingerprint = (peer.is_none()
                && !is_external_agent
                && request_is_cacheable(&request))
            .then(|| {
                CommandFingerprint::from_command_and_request(&command, &request)
                    .with_browser_protection_revision(browser_revision)
            });
            if let Some(fingerprint) = fingerprint.as_ref() {
                if let Err(error) = router.authorize_cached_replay(&command, &request).await {
                    let transport_error = if peer.is_some() {
                        unix_access::access_transport_error(&error)
                    } else {
                        map_kernel_error(&error)
                    };
                    let _ = try_send_outgoing_frame(
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        &runtime.transport_health,
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(None),
                            error: Some(transport_error),
                        },
                        command.session_id.as_deref(),
                        command.attachment_id.as_deref(),
                    );
                    return;
                }
                match runtime
                    .command_result_cache
                    .reserve(&cache_command_id, fingerprint)
                    .await
                {
                    CommandReservation::Wait(wait_rx) => {
                        let outgoing_tx = outgoing_tx.clone();
                        let close_tx = close_tx.clone();
                        let close_requested = Arc::clone(close_requested);
                        let transport_health = runtime.transport_health.clone();
                        let session_id = command.session_id.clone();
                        let attachment_id = command.attachment_id.clone();
                        let replay_router = Arc::clone(router);
                        let replay_state = router.runtime_state();
                        let replay_command = command.clone();
                        let replay_request = Box::new(request.clone());
                        let replay_peer = peer.cloned();
                        let replay_job_token = connection.access_job_token.map(str::to_owned);
                        let replay_bound_grant = Arc::clone(connection.bound_grant);
                        let replay_agent_holder = agent_holder.cloned();
                        tokio::spawn(async move {
                            let Ok(cached) = wait_rx.await else {
                                let _ = try_send_outgoing_frame(
                                    &outgoing_tx,
                                    &close_tx,
                                    &close_requested,
                                    &transport_health,
                                    KernelOutgoingFrame::Response {
                                        kernel: None,
                                        request_id,
                                        response: Box::new(None),
                                        error: Some(KernelTransportError {
                                            code: "duplicate_command_unavailable".to_string(),
                                            message:
                                                "original duplicate command result was unavailable"
                                                    .to_string(),
                                            retryable: true,
                                        }),
                                    },
                                    session_id.as_deref(),
                                    attachment_id.as_deref(),
                                );
                                return;
                            };
                            let live_error = if replay_peer.is_some()
                                && !unix_access::delivery_live(
                                    &replay_state,
                                    replay_peer.as_ref(),
                                    replay_job_token.as_deref(),
                                    &replay_bound_grant,
                                ) {
                                Some(
                                    crate::runtime::kernel_access::Refusal::Ended.transport_error(),
                                )
                            } else if let Some(holder) = replay_agent_holder.as_ref() {
                                match holder.live(&replay_router) {
                                    None => Some(
                                        crate::runtime::kernel_access::Refusal::Ended
                                            .transport_error(),
                                    ),
                                    Some(live)
                                        if live
                                            .outside_job_room(&replay_router, &replay_request)
                                            .await =>
                                    {
                                        Some(KernelTransportError {
                                            code: "kernel_access_denied".into(),
                                            message:
                                                "This agent CLI credential is scoped to its own Room."
                                                    .into(),
                                            retryable: false,
                                        })
                                    }
                                    Some(_) => None,
                                }
                            } else {
                                None
                            };
                            let (response, error) = if let Some(error) = live_error {
                                (Box::new(None), Some(error))
                            } else if let Err(error) = replay_router
                                .authorize_cached_replay(&replay_command, &replay_request)
                                .await
                            {
                                let transport_error = if replay_peer.is_some() {
                                    unix_access::access_transport_error(&error)
                                } else {
                                    map_kernel_error(&error)
                                };
                                (Box::new(None), Some(transport_error))
                            } else {
                                match replay_state
                                    .validate_kernel_browser_receipt(
                                        &replay_command,
                                        &replay_request,
                                        browser_revision,
                                    )
                                    .await
                                {
                                    Ok(()) => (cached.response_value(), cached.error),
                                    Err(error) => (Box::new(None), Some(map_kernel_error(&error))),
                                }
                            };
                            let _ = try_send_outgoing_frame(
                                &outgoing_tx,
                                &close_tx,
                                &close_requested,
                                &transport_health,
                                KernelOutgoingFrame::Response {
                                    kernel: None,
                                    request_id,
                                    response,
                                    error,
                                },
                                session_id.as_deref(),
                                attachment_id.as_deref(),
                            );
                        });
                        return;
                    }
                    CommandReservation::Conflict(detail) => {
                        runtime.transport_health.record_duplicate_command_conflict();
                        let _ = try_send_outgoing_frame(
                            outgoing_tx,
                            close_tx,
                            close_requested,
                            &runtime.transport_health,
                            KernelOutgoingFrame::Response {
                                kernel: None,
                                request_id,
                                response: Box::new(None),
                                error: Some(KernelTransportError {
                                    code: "duplicate_command_conflict".to_string(),
                                    message: detail.format_message(&command.command_id),
                                    retryable: false,
                                }),
                            },
                            command.session_id.as_deref(),
                            command.attachment_id.as_deref(),
                        );
                        return;
                    }
                    CommandReservation::Dispatch => {}
                }
            }
            let permit = match inbound_request_admission
                .try_acquire(connection_inbound_request_permits, &command.priority)
            {
                Ok(permit) => permit,
                Err(error) => {
                    if fingerprint.is_some() {
                        runtime
                            .command_result_cache
                            .forget_pending(&cache_command_id)
                            .await;
                    }
                    runtime.transport_health.record_inbound_overload_rejection();
                    let _ = try_send_outgoing_frame(
                        outgoing_tx,
                        close_tx,
                        close_requested,
                        &runtime.transport_health,
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(None),
                            error: Some(KernelTransportError {
                                code: "kernel_request_overloaded".to_string(),
                                message: format!(
                                    "kernel request admission queue overloaded: {error}"
                                ),
                                retryable: true,
                            }),
                        },
                        command.session_id.as_deref(),
                        command.attachment_id.as_deref(),
                    );
                    return;
                }
            };
            if !crate::runtime::command_latency::is_quiet_success_command_type(
                &command.command_type,
            ) {
                crate::logging::info_with_fields(
                    "daemon.runtime_transport",
                    "kernel command accepted",
                    serde_json::json!({
                        "request_id": request_id,
                        "command_id": command.command_id,
                        "command_type": command.command_type,
                        "correlation_id": command.correlation_id,
                        "priority": format!("{:?}", command.priority),
                        "session_id": command.session_id,
                        "attachment_id": command.attachment_id,
                        "agent_id": command.agent_id,
                        "connection_class": connection_class,
                    }),
                );
            }
            let runtime = Arc::clone(runtime);
            let router = Arc::clone(router);
            let outgoing_tx = outgoing_tx.clone();
            let close_tx = close_tx.clone();
            let close_requested = Arc::clone(close_requested);
            let reach_unlock_wait = reach.as_ref().map(|reach| reach.id.clone());
            let turn = crate::transport::relay_client::send_now_key(&request)
                .map(|key| runtime.send_order.reserve_payload(key));
            tokio::spawn(async move {
                let _permit = permit;
                let session_id = command.session_id.clone();
                let attachment_id = command.attachment_id.clone();
                let reach_ready = if let Some(reach_id) = reach_unlock_wait {
                    router
                        .runtime_state()
                        .wait_and_authorize_reach(&reach_id, &request, false)
                        .await
                } else {
                    Ok(())
                };
                let response = match reach_ready {
                    Ok(()) => {
                        #[cfg(test)]
                        if fingerprint.is_some() {
                            runtime.command_result_cache.await_dispatch_for_test().await;
                        }
                        let turn = match turn {
                            Some(turn) => turn.enter(false).await,
                            None => None,
                        };
                        crate::transport::relay_client::serve_holding(
                            turn,
                            Box::pin(router.dispatch(command, request)),
                        )
                        .await
                    }
                    Err(error) => Err(error),
                };
                let outgoing = match response {
                    Ok(response) => {
                        let mut response = serde_json::to_value(response).unwrap_or(Value::Null);
                        if let Some((_, _, event)) =
                            crate::transport::kernel_browser_display::take_display_event(
                                &mut response,
                            )
                        {
                            if !try_send_outgoing_frame(
                                &outgoing_tx,
                                &close_tx,
                                &close_requested,
                                &runtime.transport_health,
                                KernelOutgoingFrame::Event {
                                    kernel: None,
                                    // MD-DISPLAY-04: no durable replay cursor.
                                    // Per-display sequence lives inside frame.
                                    event_id: 0,
                                    event: Box::new(event),
                                },
                                None,
                                None,
                            ) {
                                return;
                            }
                        }
                        KernelOutgoingFrame::Response {
                            kernel: None,
                            request_id,
                            response: Box::new(Some(response)),
                            error: None,
                        }
                    }
                    Err(error) => KernelOutgoingFrame::Response {
                        kernel: None,
                        request_id,
                        response: Box::new(None),
                        error: Some(map_kernel_error(&error)),
                    },
                };
                if let Some(fingerprint) = fingerprint {
                    runtime
                        .command_result_cache
                        .complete(cache_command_id, fingerprint, &outgoing)
                        .await;
                }
                let _ = try_send_outgoing_frame(
                    &outgoing_tx,
                    &close_tx,
                    &close_requested,
                    &runtime.transport_health,
                    outgoing,
                    session_id.as_deref(),
                    attachment_id.as_deref(),
                );
            });
        }
        KernelIncomingFrame::Subscribe {
            request_id,
            session_id,
            attachment_id,
            subscription_scope,
            resume_from_event_id,
            heartbeat_interval_ms,
            kernel,
        } => {
            let refuse = |error: KernelTransportError| {
                let _ = try_send_outgoing_frame(
                    outgoing_tx,
                    close_tx,
                    close_requested,
                    &runtime.transport_health,
                    KernelOutgoingFrame::Response {
                        kernel: None,
                        request_id: request_id.clone(),
                        response: Box::new(None),
                        error: Some(error),
                    },
                    None,
                    None,
                );
            };
            if let Some(kernel) = kernel {
                let caller = match (external_caller.as_ref(), agent_live.as_ref()) {
                    (Some(caller), _) => Ok(caller.clone()),
                    (None, Some(live)) => live.gateway_caller(router, None).await,
                    (None, None) => Err(KernelTransportError {
                        code: "kernel_not_available".into(),
                        message: KERNEL_ROUTING_ACCESS_REQUIRED.into(),
                        retryable: false,
                    }),
                };
                let caller = match caller {
                    Ok(caller) => caller,
                    Err(error) => {
                        refuse(error);
                        return;
                    }
                };
                if heartbeat_interval_ms.is_some() {
                    refuse(KernelTransportError {
                        code: "heartbeat_interval_not_routable".into(),
                        message: "a subscription routed to another kernel uses that kernel's heartbeat interval; leave heartbeat_interval_ms out".into(),
                        retryable: false,
                    });
                    return;
                }
                unix_access::serve_gateway_subscription(
                    &connection,
                    request_id,
                    kernel,
                    crate::runtime::kernel_gateway::SubscribeRequest {
                        grant_id: caller.caller_id.clone(),
                        session_id,
                        attachment_id,
                        scope: subscription_scope,
                        resume_from_event_id,
                    },
                )
                .await;
                return;
            }
            let heartbeat_interval = match requested_heartbeat_interval(
                heartbeat_interval_ms,
                subscriptions::subscription_heartbeat_interval(),
            ) {
                Ok(interval) => interval,
                Err(error) => {
                    refuse(error);
                    return;
                }
            };
            let scope = kernel_subscription_scope(subscription_scope.as_deref());
            if agent_live.as_ref().is_some_and(|live| {
                session_id != live.session_id() || scope != KernelSubscriptionScope::Session
            }) {
                let _ = try_send_outgoing_frame(
                    outgoing_tx,
                    close_tx,
                    close_requested,
                    &runtime.transport_health,
                    agent_cli::room_refusal(request_id),
                    None,
                    None,
                );
                return;
            }
            if subscription_scope.as_deref()
                == Some(crate::runtime::ui_surface::UI_SURFACE_SUBSCRIPTION_SCOPE)
            {
                refuse(KernelTransportError {
                    code: "ui_surface_relay_only".into(),
                    message: "ui_surface subscriptions are served over the relay; a shell tab registers its UI on its relay link".into(),
                    retryable: false,
                });
                return;
            }
            if scope == KernelSubscriptionScope::KernelResources {
                if !try_send_outgoing_frame(
                    outgoing_tx,
                    close_tx,
                    close_requested,
                    &runtime.transport_health,
                    KernelOutgoingFrame::Response {
                        kernel: None,
                        request_id: request_id.clone(),
                        response: Box::new(Some(serde_json::json!({
                            "ok": true,
                            "resumed_from_event_id": null,
                        }))),
                        error: None,
                    },
                    None,
                    None,
                ) {
                    return;
                }
                let (inbox, updates) = crate::transport::kernel_resource_feed::watch_inbox();
                let source = if peer.is_some() {
                    KernelCommandSource::LocalIpc
                } else {
                    KernelCommandSource::LocalCli
                };
                let feed_router = Arc::clone(router);
                let feed_runtime = Arc::clone(runtime);
                let feed_outgoing = outgoing_tx.clone();
                let feed_close = close_tx.clone();
                let feed_close_requested = Arc::clone(close_requested);
                let next_event_id = Arc::new(std::sync::atomic::AtomicU64::new(1));
                let task = tokio::spawn(async move {
                    crate::transport::kernel_resource_feed::run_kernel_resource_feed(
                        feed_router,
                        source,
                        updates,
                        heartbeat_interval,
                        move |event| {
                            let runtime = Arc::clone(&feed_runtime);
                            let outgoing_tx = feed_outgoing.clone();
                            let close_tx = feed_close.clone();
                            let close_requested = Arc::clone(&feed_close_requested);
                            let event_id = next_event_id.fetch_add(1, Ordering::Relaxed);
                            async move {
                                runtime.transport_health.record_emitted_event();
                                try_send_outgoing_frame(
                                    &outgoing_tx,
                                    &close_tx,
                                    &close_requested,
                                    &runtime.transport_health,
                                    KernelOutgoingFrame::Event {
                                        event_id,
                                        kernel: None,
                                        event: Box::new(event),
                                    },
                                    None,
                                    None,
                                )
                            }
                        },
                    )
                    .await;
                });
                {
                    let mut state = connection_state.lock().await;
                    if let Some(previous) = state.watch_task.take() {
                        previous.abort();
                    }
                    if state.subscription.is_none() {
                        runtime.transport_health.record_subscription_opened();
                    }
                    state.resource_watch = Some((request_id, inbox));
                    state.subscription = Some(KernelSubscription {
                        session_id,
                        attachment_id,
                        subscription_scope: scope,
                        connection_class,
                        heartbeat_interval,
                    });
                    state.watch_task = Some(task);
                }
                record_connection_subscription_heartbeat(router, connection_state).await;
                return;
            }
            crate::logging::info_with_fields(
                "daemon.runtime_transport",
                "kernel websocket subscribed",
                serde_json::json!({
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "subscription_scope": subscription_scope,
                    "resume_from_event_id": resume_from_event_id,
                    "connection_class": connection_class,
                }),
            );
            if scope != KernelSubscriptionScope::RoomList
                && (session_id == ROOM_LIST_SENTINEL_ID || attachment_id == ROOM_LIST_SENTINEL_ID)
            {
                crate::logging::warn_with_fields(
                    "daemon.runtime_transport",
                    "room-list inventory sentinel arrived without subscription scope",
                    serde_json::json!({
                        "session_id": session_id,
                        "attachment_id": attachment_id,
                        "subscription_scope": subscription_scope,
                        "diagnosis": "client likely dropped subscription_scope=room_list",
                    }),
                );
            }
            let replay_gap = if scope == KernelSubscriptionScope::RoomList {
                None
            } else {
                let replay_result = replay_recent_events(
                    runtime,
                    outgoing_tx,
                    close_tx,
                    close_requested,
                    &session_id,
                    &attachment_id,
                    resume_from_event_id,
                )
                .await;
                match replay_result {
                    ReplaySubscriptionResult::Gap(gap) => {
                        emit_replay_gap_snapshot(
                            router,
                            runtime,
                            outgoing_tx,
                            close_tx,
                            close_requested,
                            &session_id,
                            &attachment_id,
                            connection_class,
                        )
                        .await;
                        Some(gap)
                    }
                    ReplaySubscriptionResult::Overflow => return,
                    ReplaySubscriptionResult::Complete | ReplaySubscriptionResult::NoCursor => None,
                }
            };
            if !try_send_outgoing_frame(
                outgoing_tx,
                close_tx,
                close_requested,
                &runtime.transport_health,
                KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id,
                    response: Box::new(Some(serde_json::json!({
                        "ok": true,
                        "resumed_from_event_id": resume_from_event_id,
                        "replay_gap": replay_gap.as_ref().map(|gap| serde_json::json!({
                            "requested_from_event_id": gap.requested_from_event_id,
                            "first_retained_event_id": gap.first_retained_event_id,
                            "latest_event_id": gap.latest_event_id,
                        })),
                    }))),
                    error: None,
                },
                if subscription_scope.as_deref() == Some(ROOM_LIST_SUBSCRIPTION_SCOPE) {
                    None
                } else {
                    Some(&session_id)
                },
                if subscription_scope.as_deref() == Some(ROOM_LIST_SUBSCRIPTION_SCOPE) {
                    None
                } else {
                    Some(&attachment_id)
                },
            ) {
                return;
            }
            {
                let mut state = connection_state.lock().await;
                state.resource_watch = None;
                if let Some(task) = state.watch_task.take() {
                    task.abort();
                }
                if state.subscription.is_none() {
                    runtime.transport_health.record_subscription_opened();
                }
                state.subscription = Some(KernelSubscription {
                    session_id: session_id.clone(),
                    attachment_id: attachment_id.clone(),
                    subscription_scope: scope.clone(),
                    connection_class,
                    heartbeat_interval,
                });
                state.watch_task = Some(tokio::spawn(run_subscription_loop(
                    Arc::clone(router),
                    Arc::clone(runtime),
                    outgoing_tx.clone(),
                    close_tx.clone(),
                    Arc::clone(close_requested),
                    KernelSubscription {
                        session_id: session_id.clone(),
                        attachment_id: attachment_id.clone(),
                        subscription_scope: scope,
                        connection_class,
                        heartbeat_interval,
                    },
                )));
            }
            record_connection_subscription_heartbeat(router, connection_state).await;
        }
        KernelIncomingFrame::Unsubscribe { request_id } => {
            crate::logging::info_with_fields(
                "daemon.runtime_transport",
                "kernel websocket unsubscribed",
                serde_json::json!({}),
            );
            {
                let mut state = connection_state.lock().await;
                state.resource_watch = None;
                if state.subscription.take().is_some() {
                    runtime.transport_health.record_subscription_closed();
                }
                if let Some(task) = state.watch_task.take() {
                    task.abort();
                }
            }
            let _ = try_send_outgoing_frame(
                outgoing_tx,
                close_tx,
                close_requested,
                &runtime.transport_health,
                KernelOutgoingFrame::Response {
                    kernel: None,
                    request_id,
                    response: Box::new(Some(serde_json::json!({ "ok": true }))),
                    error: None,
                },
                None,
                None,
            );
        }
    }
}
pub struct KernelBootListener {
    listener: Option<StdTcpListener>,
    local_auth: Option<KernelLocalAuth>,
    local_auth_token_file: Option<local_auth::LocalAuthTokenFile>,
    shutdown: Option<std::sync::mpsc::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl KernelBootListener {
    pub fn bind(host: &str, port: u16) -> Result<Self, DaemonError> {
        #[cfg(unix)]
        let listener =
            crate::hot_reload::tcp_listener("kernel", host, crate::config::ListenPort::Exact(port));
        #[cfg(not(unix))]
        let listener = StdTcpListener::bind((host, port));
        let listener = listener.map_err(|error| DaemonError::LocalTransport {
            operation: "bind booting kernel websocket",
            message: error.to_string(),
        })?;
        Self::from_std_listener(listener)
    }

    pub(crate) fn from_std_listener(listener: StdTcpListener) -> Result<Self, DaemonError> {
        initialize_kernel_local_auth_from_env()?;
        Self::from_std_listener_with_host_token(listener, configured_kernel_local_auth_token())
    }

    fn from_std_listener_with_host_token(
        listener: StdTcpListener,
        host_token: Option<Arc<str>>,
    ) -> Result<Self, DaemonError> {
        // Row 249: prepare and write the local auth token immediately once the
        // port is owned, while the booting 503 responder stays active until
        // the authenticated WebSocket server is ready to accept.
        let (local_auth, local_auth_token_file) =
            KernelLocalAuth::for_local_kernel(host_token, listener.local_addr())?;
        let boot_listener = listener
            .try_clone()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "clone booting kernel websocket listener",
                message: error.to_string(),
            })?;
        boot_listener
            .set_nonblocking(true)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "configure booting kernel websocket listener",
                message: error.to_string(),
            })?;
        let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("chariox-kernel-boot-listener".to_string())
            .spawn(move || {
                let body = br#"{"phase":"booting","runtime_ready":false,"event_ready":false}"#;
                let respond_booting = |mut stream: std::net::TcpStream| {
                    consume_boot_request(&mut stream);
                    let response = format!(
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nRetry-After: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.write_all(body);
                    let _ = stream.flush();
                };
                loop {
                    let stopping = shutdown_rx.try_recv().is_ok();
                    match boot_listener.accept() {
                        Ok((stream, _)) => {
                            respond_booting(stream);
                            if stopping {
                                // Drain any pre-ready backlog connections (bounded so
                                // a client flood cannot stall handoff).
                                for _ in 0..63 {
                                    match boot_listener.accept() {
                                        Ok((stream, _)) => respond_booting(stream),
                                        Err(_) => break,
                                    }
                                }
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if stopping {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|error| DaemonError::LocalTransport {
                operation: "start booting kernel websocket listener",
                message: error.to_string(),
            })?;
        Ok(Self {
            listener: Some(listener),
            local_auth: Some(local_auth),
            local_auth_token_file,
            shutdown: Some(shutdown_tx),
            worker: Some(worker),
        })
    }

    pub(crate) fn into_ready_parts(
        mut self,
    ) -> Result<
        (
            StdTcpListener,
            KernelLocalAuth,
            Option<local_auth::LocalAuthTokenFile>,
        ),
        DaemonError,
    > {
        self.stop_worker();
        let listener = self
            .listener
            .take()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "adopt booting kernel websocket listener",
                message: "boot listener was already consumed".to_string(),
            })?;
        let local_auth = self
            .local_auth
            .take()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "adopt booting kernel local auth",
                message: "boot listener local auth was already consumed".to_string(),
            })?;
        let token_file = self.local_auth_token_file.take();
        Ok((listener, local_auth, token_file))
    }

    pub fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        self.listener
            .as_ref()
            .ok_or_else(|| std::io::Error::other("boot listener was already consumed"))?
            .local_addr()
    }

    fn stop_worker(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn consume_boot_request(stream: &mut std::net::TcpStream) {
    const MAX_BOOT_REQUEST_HEADER_BYTES: usize = 8 * 1024;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut request = [0_u8; MAX_BOOT_REQUEST_HEADER_BYTES];
    let mut consumed = 0;
    while consumed < request.len() {
        match stream.read(&mut request[consumed..]) {
            Ok(0) => break,
            Ok(read) => {
                consumed += read;
                if request[..consumed]
                    .windows(4)
                    .any(|window| window == b"\r\n\r\n")
                {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(_) => break,
        }
    }
}

impl Drop for KernelBootListener {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod boot_listener_tests {
    use super::{
        run_kernel_websocket_server_with_router_on_boot_listener, KernelBootListener,
        KernelLocalAuth,
    };
    use crate::config::DaemonConfig;
    use crate::runtime::router::CommandRouter;
    use crate::DaemonApp;
    use std::io::{Read, Write};
    use std::net::TcpListener as StdTcpListener;
    use std::sync::Arc;
    use tokio::sync::{oneshot, Mutex};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::HeaderValue;

    #[test]
    fn boot_listener_reports_booting_then_hands_off_the_same_socket() {
        crate::test_support::isolated_env_test!();
        let raw = StdTcpListener::bind("127.0.0.1:0").expect("raw listener should bind");
        let boot = KernelBootListener::from_std_listener_with_host_token(raw, None)
            .expect("boot listener should bind");
        let address = boot.local_addr().expect("boot address should resolve");
        let token_path = DaemonConfig::default_kernel_local_auth_token_path(address.port());
        let written_token = std::fs::read_to_string(&token_path)
            .expect("local auth token file must exist while booting")
            .trim()
            .to_string();
        assert!(
            written_token.starts_with("chx_kat_"),
            "unexpected token prefix: {written_token}"
        );

        let mut client = std::net::TcpStream::connect(address).expect("boot client should connect");
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .expect("read timeout should configure");
        client.write_all(b"GET /kernel HTTP/1.1\r\n\r\n").unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 503"));
        assert!(response.contains(r#""phase":"booting""#));

        let (listener, local_auth, _token_guard) =
            boot.into_ready_parts().expect("listener should hand off");
        let header = HeaderValue::from_str(&format!("Bearer {written_token}")).unwrap();
        assert!(
            local_auth.admit(Some(&header)).is_some(),
            "handed-off auth must match the token file already written during boot"
        );
        let second = std::thread::spawn(move || {
            std::net::TcpStream::connect(address).expect("runtime client should connect")
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            match listener.accept() {
                Ok(_) => break,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "handed-off listener did not accept before deadline"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(error) => panic!("handed-off listener should accept: {error}"),
            }
        }
        second.join().expect("runtime client should join");
    }

    #[test]
    fn row249_failed_bind_does_not_overwrite_running_kernel_token_and_drop_cleans_up() {
        crate::test_support::isolated_env_test!();
        let raw = StdTcpListener::bind("127.0.0.1:0").expect("first listener should bind");
        let port = raw.local_addr().unwrap().port();
        let boot = KernelBootListener::from_std_listener_with_host_token(raw, None)
            .expect("first boot listener should start");
        let token_path = DaemonConfig::default_kernel_local_auth_token_path(port);
        let first_token = std::fs::read_to_string(&token_path)
            .expect("first kernel token file should exist")
            .trim()
            .to_string();

        // A second bind on the same occupied port must fail before touching the token file.
        let second = KernelBootListener::bind("127.0.0.1", port);
        assert!(second.is_err(), "duplicate bind on occupied port must fail");
        let after_failed_bind = std::fs::read_to_string(&token_path)
            .expect("running kernel token file must remain intact")
            .trim()
            .to_string();
        assert_eq!(after_failed_bind, first_token);

        // Dropping an unhanded-off boot listener (e.g., failed bootstrap) removes its token file.
        drop(boot);
        assert!(
            !token_path.exists(),
            "dropping boot listener before handoff must clean up its token file"
        );
    }

    #[test]
    fn row249_boot_handoff_serves_503_before_ready_then_admits_prewritten_token_and_rejects_unauth()
    {
        crate::test_support::isolated_env_test!();
        std::thread::Builder::new()
            .name("row249-boot-handoff".to_string())
            .stack_size(16 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime should build")
                    .block_on(async {
            let raw = StdTcpListener::bind("127.0.0.1:0").expect("listener should bind");
            let address = raw.local_addr().unwrap();
            let boot = KernelBootListener::from_std_listener_with_host_token(raw, None)
                .expect("boot listener should bind and prepare local auth");
            let token_path = DaemonConfig::default_kernel_local_auth_token_path(address.port());
            let token = std::fs::read_to_string(&token_path)
                .expect("token file must already be written before bootstrap completes")
                .trim()
                .to_string();

            // Early WebSocket client during boot gets retryable 503, never 401.
            let early = connect_async(format!("ws://{address}/kernel")).await;
            let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = early else {
                panic!("early client during boot must receive HTTP 503, got {early:?}");
            };
            assert_eq!(response.status().as_u16(), 503);

            // Start the real kernel server from that same boot listener.
            let mut config = DaemonConfig::for_tests();
            config.kernel_websocket_port = address.port();
            let app = DaemonApp::bootstrap(config).expect("daemon app should bootstrap");
            let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
                Arc::new(Mutex::new(app)),
                8,
            ));
            let (stop_tx, stop_rx) = oneshot::channel::<()>();
            let server = tokio::spawn(async move {
                run_kernel_websocket_server_with_router_on_boot_listener(
                    router,
                    boot,
                    None,
                    async move {
                        let _ = stop_rx.await;
                    },
                )
                .await
            });

            // Retry with the token that was already on disk during boot: gets either 503 (while
            // finishing handoff) or immediate 101 Switching Protocols, NEVER 401.
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let mut req = format!("ws://{address}/kernel")
                    .into_client_request()
                    .unwrap();
                req.headers_mut().insert(
                    "authorization",
                    HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
                );
                match connect_async(req).await {
                    Ok((mut ws, _)) => {
                        let _ = ws.close(None).await;
                        break;
                    }
                    Err(tokio_tungstenite::tungstenite::Error::Http(resp))
                        if resp.status().as_u16() == 503 =>
                    {
                        assert!(
                            tokio::time::Instant::now() < deadline,
                            "timed out waiting for boot handoff"
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    Err(other) => {
                        panic!("client with prewritten token must never fail with 401 or error: {other:?}")
                    }
                }
            }

            // Once ready, a genuinely unauthenticated client is still rejected with HTTP 401.
            let unauth = connect_async(format!("ws://{address}/kernel")).await;
            let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = unauth else {
                panic!("unauthenticated client after ready must receive HTTP 401, got {unauth:?}");
            };
            assert_eq!(response.status().as_u16(), 401);

            // Host-token mode writes no local token file.
            let host_raw = StdTcpListener::bind("127.0.0.1:0").unwrap();
            let host_port = host_raw.local_addr().unwrap().port();
            let host_boot = KernelBootListener::from_std_listener_with_host_token(
                host_raw,
                Some(Arc::from("host-sentinel-249")),
            )
            .expect("host boot listener should bind");
            let (_, host_auth, host_guard) = host_boot.into_ready_parts().unwrap();
            assert!(matches!(host_auth, KernelLocalAuth::HostToken(_)));
            assert!(host_guard.is_none());
            assert!(!DaemonConfig::default_kernel_local_auth_token_path(host_port).exists());

            let _ = stop_tx.send(());
            server
                .await
                .expect("server task should join")
                .expect("server should shut down cleanly");
                    });
            })
            .expect("test thread should spawn")
            .join()
            .unwrap_or_else(|error| std::panic::resume_unwind(error));
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(all(test, unix))]
#[test]
fn mp11_fifo_input_fails_without_waiting_for_a_writer() {
    crate::test_support::assert_fifo_rejected(|path| {
        read_kernel_local_auth_token_file(path.to_str().unwrap()).is_err()
    });
}
