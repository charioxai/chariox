//! Bidirectional FD3 supervisor managing one contained Node.js LTS child process.
//! Enforces 64-call concurrency, per-call deadlines, cancellation grace,
//! wire validation of all child frames, cgroup v2 + RSS OOM enforcement,
//! and clean restart with idempotent-tool replay on trap/OOM.
use crate::{
    containment::{ContainmentPaths, PreparedContainment},
    harness::HarnessFile,
    limits::Limits,
    watchdog::MemoryWatchdog,
};
use chariox_app_runtime::{
    wire::{Channel, Failure, Message, Outcome, RemoteError, Sender, Success, WIRE_VERSION},
    worker_process::node_config::NodeLaunch,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::net::UnixStream as TokioUnixStream;

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const RESTART_READY_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum rapid post-ready restarts before exiting so kernel lifecycle can quarantine.
const MAX_RAPID_RESTARTS: u32 = 3;
/// Healthy uptime after which rapid-restart history resets.
const RAPID_RESTART_WINDOW: Duration = Duration::from_secs(60);

struct RestartBudget {
    rapid_failures: u32,
    last_started_at: Instant,
}

impl RestartBudget {
    fn new(now: Instant) -> Self {
        Self {
            rapid_failures: 0,
            last_started_at: now,
        }
    }

    fn on_start(&mut self, now: Instant) {
        self.last_started_at = now;
    }

    /// Record a post-ready child failure and return the delay before restarting,
    /// or `None` once the rapid-restart cap is exceeded.
    fn on_failure(&mut self, now: Instant) -> Option<Duration> {
        if now.saturating_duration_since(self.last_started_at) >= RAPID_RESTART_WINDOW {
            self.rapid_failures = 0;
        }
        self.rapid_failures = self.rapid_failures.saturating_add(1);
        if self.rapid_failures > MAX_RAPID_RESTARTS {
            return None;
        }
        let delay = match self.rapid_failures {
            1 => Duration::ZERO,
            2 => Duration::from_secs(1),
            _ => Duration::from_secs(4),
        };
        Some(delay)
    }
}

#[derive(Clone)]
struct InFlightCall {
    request: Message,
    idempotent: bool,
    attempts: u8,
    deadline: Instant,
    cancelled: Option<&'static str>,
    cancel_grace_at: Option<Instant>,
}

struct NodeChild {
    child: Option<Child>,
    watchdog: MemoryWatchdog,
    #[cfg(target_os = "linux")]
    cgroup: Option<crate::containment::cgroup::CgroupGuard>,
}

impl NodeChild {
    fn oom_killed(&self) -> bool {
        if self.watchdog.triggered() {
            return true;
        }
        #[cfg(target_os = "linux")]
        if self.cgroup.as_ref().is_some_and(|cg| cg.oom_killed()) {
            return true;
        }
        false
    }

    fn set_watchdog_active(&self, active: bool) {
        self.watchdog.set_active(active);
    }

    fn oom_notify(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.watchdog.oom_notify()
    }

    fn kill_and_reap(&mut self) {
        self.watchdog.stop();
        // Take ownership of the child handle so a second call or Drop never
        // signals a reaped (and potentially recycled) PID.
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Ok(pid) = libc::pid_t::try_from(child.id()) {
            if pid > 1 {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        let _ = child.wait();
    }
}

impl Drop for NodeChild {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

struct TaskAbortGuard(tokio::task::JoinHandle<()>);

impl Drop for TaskAbortGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run `wire::Reader::receive` inside a dedicated task so `tokio::select!` in
/// the coordinator never drops an in-progress frame read mid-header or mid-body.
fn spawn_reader_task(
    mut reader: chariox_app_runtime::wire::Reader<tokio::io::ReadHalf<TokioUnixStream>>,
) -> (
    tokio::sync::mpsc::Receiver<Result<Message, String>>,
    tokio::sync::watch::Receiver<bool>,
    TaskAbortGuard,
) {
    let (tx, rx) = tokio::sync::mpsc::channel(128);
    let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        loop {
            match reader.receive(FRAME_TIMEOUT).await {
                Ok(msg) => {
                    if tx.send(Ok(msg)).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = closed_tx.send(true);
                    let _ = tx.send(Err(err.to_string())).await;
                    break;
                }
            }
        }
        let _ = closed_tx.send(true);
    });
    (rx, closed_rx, TaskAbortGuard(handle))
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn remote_error(code: &str, message: impl Into<String>, retryable: Option<bool>) -> RemoteError {
    RemoteError {
        code: code.to_owned(),
        message: message.into(),
        retryable,
    }
}

fn dup_above_four(stream: &UnixStream) -> io::Result<OwnedFd> {
    let fd = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 5) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn spawn_contained_node(
    launch: &NodeLaunch,
    harness: &HarnessFile,
    containment_paths: &ContainmentPaths,
    limits: Limits,
    include_migrations: bool,
) -> io::Result<(NodeChild, Channel<TokioUnixStream>)> {
    let prepared = PreparedContainment::prepare(containment_paths)?;
    let (parent_sdk, child_sdk) = UnixStream::pair()?;
    let (mut parent_gate, child_gate) = UnixStream::pair()?;
    parent_sdk.set_nonblocking(true)?;
    let sdk_dup = dup_above_four(&child_sdk)?;
    let gate_dup = dup_above_four(&child_gate)?;
    let sdk_raw = sdk_dup.as_raw_fd();
    let gate_raw = gate_dup.as_raw_fd();

    let entry_rel = launch.manifest.runtime.node_entry().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "manifest is not node engine")
    })?;
    let broker_contract = launch
        .manifest
        .broker_contract
        .as_deref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing brokerContract"))?;
    let release_real = std::fs::canonicalize(&containment_paths.release_root)?;
    let entry_path = release_real.join(entry_rel);
    let data_dir = containment_paths
        .writable_dirs
        .first()
        .map(std::fs::canonicalize)
        .transpose()?;
    let tmp_dir = containment_paths
        .writable_dirs
        .get(1)
        .map(std::fs::canonicalize)
        .transpose()?;

    let migrations = if include_migrations {
        launch
            .migrations
            .iter()
            .map(|m| json!({ "from": m.from, "to": m.to, "entry": m.entry }))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    let node_config = json!({
        "generation": launch.generation,
        "installationId": launch.installation_id,
        "brokerContract": broker_contract,
        "releaseRoot": release_real.to_string_lossy(),
        "entryPath": entry_path.to_string_lossy(),
        "dataDir": data_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "tmpDir": tmp_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "migrations": migrations,
    });
    let node_config_json = serde_json::to_string(&node_config)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

    let node_bin = std::fs::canonicalize(&containment_paths.node_binary)?;
    let mut cmd = Command::new(&node_bin);
    cmd.arg(format!("--max-old-space-size={}", limits.v8_heap_mib))
        .arg("--optimize-for-size")
        .arg("--expose-gc")
        .arg("--no-deprecation")
        .arg(harness.path())
        .env_clear()
        .env("LANG", "C.UTF-8")
        .env("TZ", "UTC")
        .env("OPENSSL_CONF", "/dev/null")
        .env("CHARIOX_NODE_CONFIG", node_config_json)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    // The private tmp is the App's only writable scratch place under containment: Node's
    // os.tmpdir() and SQLite's temp files (a spilled temp table or sort) must land there,
    // not in /tmp or /var/tmp, which the sandbox refuses ("unable to open database file").
    if let Some(tmp) = &tmp_dir {
        cmd.env("TMPDIR", tmp);
    }
    // Set CWD to the installation root before pre_exec/containment so relative
    // `data/...` and `tmp/...` paths match WASI preopens while `.migration` and
    // parent entries remain unreachable under Landlock/Seatbelt.
    if let Some(root) = launch.installation_root.as_deref() {
        cmd.current_dir(std::fs::canonicalize(root)?);
    }

    // SAFETY: `apply_in_child` and `dup2` perform only async-signal-safe syscalls
    // using data pre-allocated before `fork()`.
    unsafe {
        cmd.pre_exec(move || {
            if libc::dup2(sdk_raw, 3) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::dup2(gate_raw, 4) < 0 {
                return Err(io::Error::last_os_error());
            }
            prepared.apply_in_child()
        });
    }

    let child = cmd.spawn()?;
    drop((child_sdk, child_gate, sdk_dup, gate_dup));
    let pid = child.id() as libc::pid_t;

    #[cfg(target_os = "linux")]
    let cgroup = crate::containment::cgroup::CgroupGuard::attach(pid, limits.memory_bytes);
    #[cfg(target_os = "linux")]
    let has_cgroup = cgroup.is_some();
    #[cfg(not(target_os = "linux"))]
    let has_cgroup = false;

    let watchdog = MemoryWatchdog::start(
        pid,
        limits.memory_bytes,
        Duration::from_millis(limits.watchdog_interval_ms),
        has_cgroup,
    );

    // Release the contained Node child only after cgroup + RSS watchdog are active.
    if let Err(err) = parent_gate.write_all(b"GO") {
        let mut guard = NodeChild {
            child: Some(child),
            watchdog,
            #[cfg(target_os = "linux")]
            cgroup,
        };
        guard.kill_and_reap();
        return Err(err);
    }
    drop(parent_gate);

    let tokio_sdk = TokioUnixStream::from_std(parent_sdk)?;
    let channel = Channel::new(tokio_sdk, launch.generation.clone(), Sender::Worker)
        .map_err(|e| io::Error::other(e.to_string()))?;

    Ok((
        NodeChild {
            child: Some(child),
            watchdog,
            #[cfg(target_os = "linux")]
            cgroup,
        },
        channel,
    ))
}

pub fn build_containment_paths(
    launch: &NodeLaunch,
    harness: &HarnessFile,
) -> io::Result<ContainmentPaths> {
    let mut writable_dirs = Vec::new();
    if let Some(root) = launch.installation_root.as_deref() {
        let base = Path::new(root);
        let data = base.join("data");
        let tmp = base.join("tmp");
        if !data.is_dir() || !tmp.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "installation data/tmp directories are missing",
            ));
        }
        writable_dirs.push(data);
        writable_dirs.push(tmp);
    }
    Ok(ContainmentPaths {
        node_binary: PathBuf::from(&launch.node_binary),
        release_root: PathBuf::from(&launch.release_root),
        harness_file: harness.path().to_path_buf(),
        writable_dirs,
    })
}

pub async fn serve(
    launch: NodeLaunch,
    limits: Limits,
    kernel_stream: TokioUnixStream,
) -> io::Result<()> {
    limits.validate()?;
    let harness = HarnessFile::materialize()?;
    let containment_paths = build_containment_paths(&launch, &harness)?;
    let idempotent_tools: BTreeSet<String> =
        launch.manifest.idempotent_tools.iter().cloned().collect();
    let generation = launch.generation.clone();

    let kernel_channel = Channel::new(kernel_stream, generation.clone(), Sender::Supervisor)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let (kernel_reader, mut kernel_writer) = kernel_channel.split();
    let (mut kernel_rx, mut kernel_closed, _kernel_reader_guard) = spawn_reader_task(kernel_reader);

    let mut initial_registration: Option<Value> = None;
    let mut migrations_done = launch.migrations.is_empty();
    let mut in_flight: HashMap<String, InFlightCall> = HashMap::new();
    let mut restart_budget = RestartBudget::new(Instant::now());

    loop {
        restart_budget.on_start(Instant::now());
        let (mut child, child_channel) = spawn_contained_node(
            &launch,
            &harness,
            &containment_paths,
            limits,
            !migrations_done,
        )?;
        let (child_reader, mut child_writer) = child_channel.split();
        let (mut child_rx, _child_closed, child_reader_guard) = spawn_reader_task(child_reader);
        let mut child_broker_ids: BTreeSet<String> = BTreeSet::new();

        // If this is a restart after trap/OOM, wait for the replacement Node
        // child to emit `worker.ready`, verify registration matches, ack it
        // locally (never sending duplicate worker.ready to kernel), then replay
        // eligible idempotent calls!
        if let Some(expected_ready) = &initial_registration {
            let ready_wait = tokio::time::timeout(RESTART_READY_TIMEOUT, async {
                loop {
                    let msg = match child_rx.recv().await {
                        Some(Ok(msg)) => msg,
                        Some(Err(_)) | None => {
                            return Err(chariox_app_runtime::wire::WireError::Closed);
                        }
                    };
                    match msg {
                        Message::Request {
                            id, method, params, ..
                        } if method == "worker.ready" => {
                            if &params != expected_ready {
                                return Err(chariox_app_runtime::wire::WireError::Invalid(
                                    "registration changed after restart",
                                ));
                            }
                            child_writer
                                .send(
                                    &Message::Response {
                                        version: WIRE_VERSION,
                                        generation: generation.clone(),
                                        id,
                                        outcome: Outcome::Success(Success {
                                            result: Value::Null,
                                        }),
                                    },
                                    FRAME_TIMEOUT,
                                )
                                .await?;
                            return Ok(());
                        }
                        Message::Event { .. } => {
                            // Forward startup log events during restart.
                            let _ = kernel_writer.send(&msg, FRAME_TIMEOUT).await;
                        }
                        _ => {
                            return Err(chariox_app_runtime::wire::WireError::Invalid(
                                "unexpected frame before restart worker.ready",
                            ));
                        }
                    }
                }
            })
            .await;

            if !matches!(ready_wait, Ok(Ok(()))) {
                drop(child_reader_guard);
                child.kill_and_reap();
                for (id, _) in in_flight.drain() {
                    let _ = kernel_writer
                        .send(
                            &Message::Response {
                                version: WIRE_VERSION,
                                generation: generation.clone(),
                                id,
                                outcome: Outcome::Failure(Failure {
                                    error: remote_error(
                                        "APP_UNAVAILABLE",
                                        "App could not restart",
                                        Some(false),
                                    ),
                                }),
                            },
                            FRAME_TIMEOUT,
                        )
                        .await;
                }
                return Err(io::Error::other("Node worker failed to restart cleanly"));
            }

            // Replay surviving idempotent calls on the fresh Node instance.
            let replay_ids: Vec<String> = in_flight.keys().cloned().collect();
            for id in replay_ids {
                if let Some(entry) = in_flight.get(&id) {
                    if child_writer
                        .send(&entry.request, FRAME_TIMEOUT)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }

        let mut tick = tokio::time::interval(Duration::from_millis(25));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let oom_notify = child.oom_notify();
        child.set_watchdog_active(!in_flight.is_empty());

        let loss: Option<(Option<String>, &'static str, String)> = loop {
            tokio::select! {
                biased;

                // Instantaneous OOM wake even when idle with zero periodic ticks.
                _ = oom_notify.notified() => {
                    if child.oom_killed() {
                        break Some((None, "APP_MEMORY_LIMIT", "Node worker exceeded memory limit".into()));
                    }
                }

                // Deadline / cancel-grace tick runs ONLY while calls are in flight.
                _ = tick.tick(), if !in_flight.is_empty() => {
                    if child.oom_killed() {
                        break Some((None, "APP_MEMORY_LIMIT", "Node worker exceeded memory limit".into()));
                    }
                    let now = Instant::now();
                    let mut hung_id: Option<(String, &'static str)> = None;
                    let mut newly_expired: Vec<String> = Vec::new();
                    for (id, entry) in &mut in_flight {
                        if let Some(grace) = entry.cancel_grace_at {
                            if now >= grace {
                                hung_id = Some((id.clone(), entry.cancelled.unwrap_or("CANCELLED")));
                                break;
                            }
                        } else if now >= entry.deadline {
                            entry.cancelled = Some("DEADLINE_EXCEEDED");
                            entry.cancel_grace_at = Some(now + Duration::from_millis(limits.cancel_grace_ms));
                            newly_expired.push(id.clone());
                        }
                    }
                    for id in newly_expired {
                        let _ = child_writer.send(&Message::Cancel {
                            version: WIRE_VERSION,
                            generation: generation.clone(),
                            id,
                        }, FRAME_TIMEOUT).await;
                    }
                    if let Some((culprit, code)) = hung_id {
                        break Some((Some(culprit), code, "Node worker call unresponsive after cancellation".into()));
                    }
                }

                // Messages from kernel -> Node child (read by dedicated cancel-safe task).
                kernel_msg = kernel_rx.recv() => {
                    match kernel_msg {
                        Some(Ok(msg)) => match &msg {
                            Message::Request { id, method, params, deadline_ms, .. } => {
                                if in_flight.contains_key(id) {
                                    return Err(io::Error::other("duplicate active call id from supervisor"));
                                }
                                if in_flight.len() >= limits.max_calls {
                                    let _ = kernel_writer.send(&Message::Response {
                                        version: WIRE_VERSION,
                                        generation: generation.clone(),
                                        id: id.clone(),
                                        outcome: Outcome::Failure(Failure {
                                            error: remote_error("APP_BUSY", "App has 64 calls in flight", Some(true)),
                                        }),
                                    }, FRAME_TIMEOUT).await;
                                    continue;
                                }
                                let remaining = deadline_ms.saturating_sub(wall_ms()).min(limits.call_ms);
                                if remaining == 0 {
                                    let _ = kernel_writer.send(&Message::Response {
                                        version: WIRE_VERSION,
                                        generation: generation.clone(),
                                        id: id.clone(),
                                        outcome: Outcome::Failure(Failure {
                                            error: remote_error("DEADLINE_EXCEEDED", "App call deadline already expired", Some(false)),
                                        }),
                                    }, FRAME_TIMEOUT).await;
                                    continue;
                                }
                                let idempotent = method == "tools.invoke"
                                    && params.get("name").and_then(Value::as_str).is_some_and(|n| idempotent_tools.contains(n));
                                in_flight.insert(id.clone(), InFlightCall {
                                    request: msg.clone(),
                                    idempotent,
                                    attempts: 0,
                                    deadline: Instant::now() + Duration::from_millis(remaining),
                                    cancelled: None,
                                    cancel_grace_at: None,
                                });
                                child.set_watchdog_active(true);
                                if child_writer.send(&msg, FRAME_TIMEOUT).await.is_err() {
                                    let code = if child.oom_killed() { "APP_MEMORY_LIMIT" } else { "APP_TRAPPED" };
                                    break Some((Some(id.clone()), code, "Node child channel closed during dispatch".into()));
                                }
                            }
                            Message::Cancel { id, .. } => {
                                if let Some(entry) = in_flight.get_mut(id) {
                                    entry.cancelled = Some("CANCELLED");
                                    entry.cancel_grace_at = Some(Instant::now() + Duration::from_millis(limits.cancel_grace_ms));
                                }
                                let _ = child_writer.send(&msg, FRAME_TIMEOUT).await;
                            }
                            Message::Response { id, .. } => {
                                child_broker_ids.remove(id);
                                if child_writer.send(&msg, FRAME_TIMEOUT).await.is_err() {
                                    let code = if child.oom_killed() { "APP_MEMORY_LIMIT" } else { "APP_TRAPPED" };
                                    break Some((None, code, "Node child channel closed during broker response".into()));
                                }
                            }
                            Message::Event { .. } => {
                                let _ = child_writer.send(&msg, FRAME_TIMEOUT).await;
                            }
                        }
                        Some(Err(_)) | None => {
                            // Kernel closed FD3: clean shutdown.
                            drop(child_reader_guard);
                            child.kill_and_reap();
                            return Ok(());
                        }
                    }
                }

                // Messages from Node child -> kernel (read by dedicated cancel-safe task,
                // validated strictly by wire::Channel!).
                child_msg = child_rx.recv() => {
                    match child_msg {
                        Some(Ok(msg)) => match &msg {
                            Message::Request { id, method, params, .. } => {
                                if method == "worker.ready" {
                                    if initial_registration.is_some() {
                                        // Rogue duplicate worker.ready from child.
                                        break Some((None, "APP_TRAPPED", "duplicate worker.ready from Node child".into()));
                                    }
                                    initial_registration = Some(params.clone());
                                    migrations_done = true;
                                }
                                child_broker_ids.insert(id.clone());
                                if kernel_writer.send(&msg, FRAME_TIMEOUT).await.is_err() {
                                    drop(child_reader_guard);
                                    child.kill_and_reap();
                                    return Ok(());
                                }
                            }
                            Message::Response { id, .. } => {
                                let removed = in_flight.remove(id).is_some();
                                if in_flight.is_empty() {
                                    child.set_watchdog_active(false);
                                }
                                if removed
                                    && kernel_writer.send(&msg, FRAME_TIMEOUT).await.is_err()
                                {
                                    drop(child_reader_guard);
                                    child.kill_and_reap();
                                    return Ok(());
                                }
                            }
                            Message::Cancel { id, .. } => {
                                child_broker_ids.remove(id);
                                let _ = kernel_writer.send(&msg, FRAME_TIMEOUT).await;
                            }
                            Message::Event { .. } => {
                                let _ = kernel_writer.send(&msg, FRAME_TIMEOUT).await;
                            }
                        }
                        Some(Err(err)) => {
                            let code = if child.oom_killed() {
                                "APP_MEMORY_LIMIT"
                            } else {
                                "APP_TRAPPED"
                            };
                            break Some((None, code, format!("Node child exited or violated FD3 wire: {err}")));
                        }
                        None => {
                            let code = if child.oom_killed() {
                                "APP_MEMORY_LIMIT"
                            } else {
                                "APP_TRAPPED"
                            };
                            break Some((None, code, "Node child reader task closed".into()));
                        }
                    }
                }
            }
        };

        drop(child_reader_guard);

        let Some((culprit, loss_code, cause)) = loss else {
            child.kill_and_reap();
            return Ok(());
        };

        // Reap the failed/OOM'd Node child before deciding on restart.
        let oom = child.oom_killed();
        let final_code = if oom { "APP_MEMORY_LIMIT" } else { loss_code };
        child.kill_and_reap();
        eprintln!("App Node instance stopped: {final_code}; cause: {cause}");

        // Cancel any open broker requests from the dead child.
        for broker_id in child_broker_ids {
            let _ = kernel_writer
                .send(
                    &Message::Cancel {
                        version: WIRE_VERSION,
                        generation: generation.clone(),
                        id: broker_id,
                    },
                    FRAME_TIMEOUT,
                )
                .await;
        }

        // If initial startup failed before `worker.ready`, fail startup rather than looping.
        if initial_registration.is_none() {
            return Err(io::Error::other(format!(
                "Node App failed before ready ({final_code}): {cause}"
            )));
        }

        // Enforce bounded rapid-restart backoff; once exhausted, fail remaining
        // in-flight calls and exit non-zero so the kernel's lifecycle quarantine
        // takes over instead of respawning forever.
        let now = Instant::now();
        let restart_delay = restart_budget.on_failure(now);
        let will_restart = restart_delay.is_some();

        // Determine culprit if only one call was in flight when OOM/trap happened.
        let effective_culprit = culprit.or_else(|| {
            if in_flight.len() == 1 {
                in_flight.keys().next().cloned()
            } else {
                None
            }
        });

        let ids: Vec<String> = in_flight.keys().cloned().collect();
        for id in ids {
            let should_replay = will_restart
                && in_flight.get(&id).is_some_and(|entry| {
                    Some(&id) != effective_culprit.as_ref()
                        && entry.cancelled.is_none()
                        && entry.attempts == 0
                        && entry.idempotent
                        && entry.deadline > now
                });
            if should_replay {
                if let Some(entry) = in_flight.get_mut(&id) {
                    entry.attempts = 1;
                }
            } else if let Some(entry) = in_flight.remove(&id) {
                let code = if let Some(reason) = entry.cancelled {
                    reason
                } else if entry.deadline <= now {
                    "DEADLINE_EXCEEDED"
                } else if Some(&id) == effective_culprit.as_ref()
                    || final_code == "APP_MEMORY_LIMIT"
                {
                    final_code
                } else if !will_restart {
                    "APP_UNAVAILABLE"
                } else {
                    "APP_INSTANCE_RESTARTED"
                };
                let retryable = Some(code == "APP_INSTANCE_RESTARTED" && entry.idempotent);
                if kernel_writer
                    .send(
                        &Message::Response {
                            version: WIRE_VERSION,
                            generation: generation.clone(),
                            id,
                            outcome: Outcome::Failure(Failure {
                                error: remote_error(
                                    code,
                                    format!("App instance lost: {cause}"),
                                    retryable,
                                ),
                            }),
                        },
                        FRAME_TIMEOUT,
                    )
                    .await
                    .is_err()
                {
                    return Ok(());
                }
            }
        }

        let Some(delay) = restart_delay else {
            return Err(io::Error::other(format!(
                "Node worker exceeded rapid restart limit ({MAX_RAPID_RESTARTS} in {}s): {cause}",
                RAPID_RESTART_WINDOW.as_secs()
            )));
        };
        if !delay.is_zero() {
            tokio::select! {
                biased;
                _ = kernel_closed.wait_for(|closed| *closed) => return Ok(()),
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_budget_backs_off_caps_rapid_crashes_and_resets_after_healthy_run() {
        let t0 = Instant::now();
        let mut budget = RestartBudget::new(t0);
        assert_eq!(
            budget.on_failure(t0 + Duration::from_secs(1)),
            Some(Duration::ZERO)
        );
        budget.on_start(t0 + Duration::from_secs(1));
        assert_eq!(
            budget.on_failure(t0 + Duration::from_secs(2)),
            Some(Duration::from_secs(1))
        );
        budget.on_start(t0 + Duration::from_secs(3));
        assert_eq!(
            budget.on_failure(t0 + Duration::from_secs(4)),
            Some(Duration::from_secs(4))
        );
        budget.on_start(t0 + Duration::from_secs(8));
        assert_eq!(
            budget.on_failure(t0 + Duration::from_secs(9)),
            None,
            "4th rapid crash inside window must stop restarting"
        );

        // A healthy run longer than RAPID_RESTART_WINDOW resets the rapid failure count.
        let healthy_start = t0 + Duration::from_secs(10);
        budget.on_start(healthy_start);
        assert_eq!(
            budget.on_failure(healthy_start + RAPID_RESTART_WINDOW),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn kill_and_reap_consumes_child_handle_so_drop_is_noop() {
        let child = Command::new("/bin/sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let pid = child.id() as libc::pid_t;
        let watchdog =
            MemoryWatchdog::start(pid, 512 * 1024 * 1024, Duration::from_millis(50), false);
        let mut guard = NodeChild {
            child: Some(child),
            watchdog,
            #[cfg(target_os = "linux")]
            cgroup: None,
        };
        assert!(guard.child.is_some());
        guard.kill_and_reap();
        assert!(
            guard.child.is_none(),
            "first kill_and_reap must consume child handle so Drop cannot re-signal a reaped PID"
        );
        // Second call and Drop must both be clean no-ops.
        guard.kill_and_reap();
        drop(guard);
    }
}
