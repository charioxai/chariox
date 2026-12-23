// SPDX-License-Identifier: AGPL-3.0-only

use chariox_kernel::{DaemonApp, DaemonConfig};
use std::time::Instant;

mod allocator;
mod kernel_arguments;

#[cfg(all(not(test), not(debug_assertions)))]
const _: () = chariox_app_runtime::assert_production_build();

// The kernel clones sessions, snapshots and history pages on every pump and
// request. The system allocators keep that freed memory in per-thread arenas or
// zones, so a home kernel serving leased agents grew far past its live heap.
// mimalloc returns freed pages to the OS and keeps RSS near the live heap.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Tokio is the M1 async runtime baseline for the daemon because upcoming PTY,
// process, and signal-handling work all need a shared async execution model.
fn main() -> Result<(), chariox_kernel::DaemonError> {
    allocator::configure();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--copied-claude-logins")
    {
        let args: Vec<String> = std::env::args().skip(2).collect();
        match chariox_kernel::run_copied_claude_logins_cli(&args) {
            Ok(output) => {
                println!("{output}");
                return Ok(());
            }
            Err(error) => {
                eprintln!("copied-claude-logins error: {error}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--local-ui-ticket")
    {
        let args: Vec<String> = std::env::args().skip(2).collect();
        if let Err(error) = chariox_kernel::run_local_ui_ticket_cli(&args) {
            eprintln!("local-ui-ticket error: {error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--rtc-dial")
    {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rtc-dial tokio runtime");
        if let Err(error) = rt.block_on(chariox_kernel::run_cli_rtc_dial()) {
            eprintln!("rtc-dial error: {error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(all(feature = "native-display", target_os = "linux"))]
    if let Some(arg) = std::env::args_os().nth(1).filter(|arg| {
        arg == "--display-native-worker"
            || arg == "--display-native-codec-probe"
            || arg == "--display-native-codec-load"
            || arg == "--display-native-windows"
    }) {
        if arg == "--display-native-codec-probe" {
            std::process::exit(chariox_kernel::probe_native_display_codec_bounded());
        }
        let result = if arg == "--display-native-codec-load" {
            chariox_kernel::display_native::probe_codec()
        } else if arg == "--display-native-windows" {
            chariox_kernel::display_native::inventory()
        } else {
            chariox_kernel::display_native::run()
        };
        if let Err(error) = result {
            // MP-08/MP-10: fixed-label stage for the host's refusal reason.
            let stage: String = error
                .rsplit(':')
                .next()
                .unwrap_or_default()
                .trim()
                .chars()
                .filter(|c| c.is_ascii_alphabetic() || *c == ' ')
                .map(|c| {
                    if c == ' ' {
                        '_'
                    } else {
                        c.to_ascii_lowercase()
                    }
                })
                .take(48)
                .collect();
            eprintln!("MD-DISPLAY: native stage {stage}");
            std::process::exit(1);
        }
        if arg == "--display-native-codec-load" {
            println!(
                "MP-08/MP-10: native codec {}",
                chariox_kernel::display_native::codec_probe_report()
            );
        }
        return Ok(());
    }
    let _process_logs = chariox_kernel::logging::ProcessLogGuard;
    let command =
        kernel_arguments::parse(std::env::args_os().skip(1).collect()).unwrap_or_else(|message| {
            eprintln!("error: {message}\nRun chariox-kernel --help for usage.");
            std::process::exit(2);
        });
    match command {
        kernel_arguments::Command::Help => {
            println!("{}", kernel_arguments::USAGE);
            return Ok(());
        }
        kernel_arguments::Command::Version => {
            println!("chariox-kernel {}", chariox_kernel::release_version());
            return Ok(());
        }
        kernel_arguments::Command::SourceCommit => {
            // Set by the farm's cargo-slot builds and the release bundle build; a live-drill record checks it against the PR head.
            match option_env!("CHARIOX_SOURCE_COMMIT")
                .or_else(|| option_env!("CHARIOX_BUILD_SOURCE_COMMIT").filter(|s| *s != "unknown"))
            {
                Some(commit) => println!("{commit}"),
                None => {
                    eprintln!("error: this binary has no recorded source commit; build it with CHARIOX_SOURCE_COMMIT=<commit>");
                    std::process::exit(1);
                }
            }
            return Ok(());
        }
        kernel_arguments::Command::ProtocolVersion => {
            println!("{}", chariox_kernel::local::LOCAL_DAEMON_PROTOCOL_VERSION);
            return Ok(());
        }
        kernel_arguments::Command::HandoverFormat => {
            #[cfg(unix)]
            println!("{}", chariox_kernel::hot_reload::HANDOVER_FORMAT);
            return Ok(());
        }
        kernel_arguments::Command::CheckState(home) => {
            std::process::exit(chariox_kernel::app::check_state(home.as_deref()));
        }
        kernel_arguments::Command::PrepareProtectedSliceIdentity(port) => {
            let proof =
                chariox_kernel::config::prepare_protected_slice_identity("127.0.0.1", port)?;
            println!("{proof}");
            return Ok(());
        }
        mode @ (kernel_arguments::Command::OwnerManagedEnroll
        | kernel_arguments::Command::OwnerManagedReady
        | kernel_arguments::Command::OwnerManagedSelfEnroll
        | kernel_arguments::Command::OwnerManagedDeviceEnroll) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| chariox_kernel::DaemonError::LocalTransport {
                    operation: "owner-managed bootstrap",
                    message: "runtime unavailable".into(),
                })?;
            return runtime.block_on(async {
                match mode {
                    kernel_arguments::Command::OwnerManagedEnroll => {
                        chariox_kernel::owner_managed_bootstrap::enroll_from_stdin(true).await
                    }
                    kernel_arguments::Command::OwnerManagedSelfEnroll => {
                        chariox_kernel::owner_managed_bootstrap::enroll_from_stdin(false).await
                    }
                    kernel_arguments::Command::OwnerManagedDeviceEnroll => {
                        chariox_kernel::owner_managed_bootstrap::enroll_device_from_stdin().await
                    }
                    kernel_arguments::Command::OwnerManagedReady => {
                        chariox_kernel::owner_managed_bootstrap::wait_ready().await
                    }
                    _ => unreachable!(),
                }
            });
        }
        kernel_arguments::Command::ExportDirectIdentity(_)
        | kernel_arguments::Command::ApproveDirectPeer(_)
        | kernel_arguments::Command::Run => {}
    }
    // Row 1028: before anything is created or tightened, and without a log file, which would be
    // created under that same home.
    if let Err(refusal) = chariox_kernel::config::refuse_system_directories() {
        eprintln!("Cannot start kernel. {refusal}");
        std::process::exit(1);
    }
    match command {
        kernel_arguments::Command::ExportDirectIdentity(path) => {
            return DaemonConfig::load_from_env()?.export_direct_identity(&path);
        }
        kernel_arguments::Command::ApproveDirectPeer(path) => {
            let id = DaemonConfig::load_from_env()?.approve_direct_peer(&path)?;
            println!("Approved {id}");
            return Ok(());
        }
        _ => {}
    }
    let open_files_limit = chariox_kernel::open_files::configure();
    #[cfg(unix)]
    chariox_kernel::hot_reload::remember_start();
    chariox_kernel::init_runtime_process_identity();
    chariox_kernel::secret::init_vault_process_started_at_ms();
    chariox_kernel::slice::initialize_managed_docker_broker();
    chariox_kernel::runtime_transport::initialize_kernel_local_auth_from_env()?;
    // Consume bootstrap-only environment before runtime/logger workers start.
    #[cfg(unix)]
    chariox_kernel::hot_reload::receive();
    let process_started = Instant::now();
    let config_started = Instant::now();
    let config = match DaemonConfig::load_from_env() {
        Ok(config) => config,
        Err(error) => {
            if chariox_kernel::logging::init_process_logger("daemon").is_ok() {
                chariox_kernel::logging::error_with_fields(
                    "daemon.startup",
                    "kernel startup refused",
                    serde_json::json!({ "error": error.to_string() }),
                );
            }
            let reason = match error {
                chariox_kernel::DaemonError::LocalTransport { message, .. } => message,
                _ => error.to_string(),
            };
            eprintln!("Cannot start kernel. {reason}");
            drop(_process_logs);
            std::process::exit(1);
        }
    };
    for name in [
        "CHARIOX_RELAY_TOKEN",
        "CHARIOX_CLOUD_RELAY_CONFIG_JSON",
        "CHARIOX_CLOUD_RELAY_CONFIG_PATH",
    ] {
        std::env::remove_var(name);
    }
    let config_load_ms = config_started.elapsed().as_millis();
    // Before any child: the kernel's own cgroup contains every provider process.
    #[cfg(target_os = "linux")]
    if let Err(cause) = chariox_kernel::runtime::containment::establish() {
        eprintln!(
            "{} ({cause})",
            chariox_kernel::runtime::containment::REFUSAL
        );
    }
    let shutdown = chariox_kernel::shutdown::ShutdownWatchdog::install().map_err(|error| {
        chariox_kernel::DaemonError::LocalTransport {
            operation: "shutdown watchdog",
            message: format!("failed to start shutdown watchdog: {error}"),
        }
    })?;
    let worker_threads = chariox_kernel::runtime::cpu_attribution::default_tokio_worker_threads();
    chariox_kernel::runtime::cpu_attribution::record_tokio_worker_threads(worker_threads);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .thread_stack_size(chariox_kernel::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .build()
        .map_err(|error| chariox_kernel::DaemonError::LocalTransport {
            operation: "daemon runtime",
            message: format!("failed to start Tokio runtime: {error}"),
        })?;
    let result = runtime.block_on(async_main(
        config,
        process_started,
        config_load_ms,
        open_files_limit,
    ));
    chariox_kernel::shutdown::begin();
    chariox_kernel::shutdown::stage("Tokio runtime blocking jobs");
    // Runtime::drop waits forever for spawn_blocking work, even after all
    // async tasks have stopped. A filesystem or discovery call may still run.
    let teardown_started = Instant::now();
    let teardown_budget = std::time::Duration::from_secs(1);
    runtime.shutdown_timeout(teardown_budget);
    let runtime_abandoned = teardown_started.elapsed() >= teardown_budget;
    chariox_kernel::shutdown::stage("process log writer");
    drop(_process_logs);
    shutdown.finish(runtime_abandoned);
    // A provider start queued when the stop began has no Room left to end it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    chariox_kernel::runtime::containment::end_runs();
    result
}

async fn async_main(
    config: DaemonConfig,
    process_started: Instant,
    config_load_ms: u128,
    open_files_limit: chariox_kernel::open_files::OpenFilesLimit,
) -> Result<(), chariox_kernel::DaemonError> {
    if let Ok(log_path) = chariox_kernel::logging::init_process_logger("daemon") {
        chariox_kernel::logging::info_with_fields(
            "daemon.main",
            "daemon process starting",
            serde_json::json!({
                "log_path": log_path.display().to_string(),
            }),
        );
    }
    if let Some(error) = &open_files_limit.error {
        chariox_kernel::logging::warn_with_fields(
            "daemon.startup",
            "could not raise open file descriptor limit",
            serde_json::json!({
                "soft_before": open_files_limit.before,
                "soft_after": open_files_limit.after,
                "hard": open_files_limit.hard,
                "error": error,
            }),
        );
    } else {
        chariox_kernel::logging::info_with_fields(
            "daemon.startup",
            "open file descriptor limit configured",
            serde_json::json!({
                "soft_before": open_files_limit.before,
                "soft_after": open_files_limit.after,
                "hard": open_files_limit.hard,
            }),
        );
    }
    #[cfg(unix)]
    chariox_kernel::hot_reload::adopt_received_processes();
    chariox_kernel::managed_context::kernel::scavenge_source_snapshots();
    chariox_kernel::logging::info_with_fields(
        "daemon.startup",
        "daemon config loaded",
        serde_json::json!({
            "config_load_ms": config_load_ms,
            "process_elapsed_ms": process_started.elapsed().as_millis(),
            "user_config_path": config.user_config_path().display().to_string(),
            "relay_configured": config.relay_url.is_some() && config.relay_token.is_some(),
            "cloud_profile_present": config.cloud_relay.is_some(),
            "kernel_websocket_url": config.kernel_websocket_url(),
            "local_socket_path": config.local_socket_path.display().to_string(),
        }),
    );
    // Bind the local IPC socket before TCP, PID file, or durable state bootstrap so a second
    // kernel started against the same home/socket refuses immediately with the socket path.
    let unix_listener =
        match chariox_kernel::local::LocalIpcListener::bind(config.local_socket_path.clone()) {
            Ok(listener) => listener,
            Err(error) => {
                chariox_kernel::logging::error_with_fields(
                    "daemon.startup",
                    "kernel local socket startup refused",
                    serde_json::json!({
                        "local_socket_path": config.local_socket_path.display().to_string(),
                        "error": error.to_string(),
                    }),
                );
                return Err(chariox_kernel::DaemonError::LocalTransport {
                    operation: "bind Unix websocket",
                    message: error.to_string(),
                });
            }
        };
    let bind_started = Instant::now();
    let boot_listener = chariox_kernel::runtime_transport::KernelBootListener::bind(
        &config.kernel_websocket_host,
        config.kernel_websocket_port,
    )?;
    chariox_kernel::logging::info_with_fields(
        "daemon.startup",
        "kernel boot listener bound",
        serde_json::json!({
            "phase": "booting",
            "bind_ms": bind_started.elapsed().as_millis(),
            "process_elapsed_ms": process_started.elapsed().as_millis(),
            "bind_host": config.kernel_websocket_host,
            "bind_port": config.kernel_websocket_port,
            "runtime_ready": false,
            "event_ready": false,
        }),
    );
    // The new program of a hot reload keeps the PID and writes the file again.
    let _kernel_pid_file = match boot_listener
        .local_addr()
        .and_then(|address| chariox_kernel::kernel_pid_file::KernelPidFile::write(address.port()))
    {
        Ok(file) => Some(file),
        Err(error) => {
            // A pid file naming another kernel is worse than none.
            if let Ok(address) = boot_listener.local_addr() {
                let _ = std::fs::remove_file(
                    chariox_kernel::kernel_pid_file::KernelPidFile::path_for(address.port()),
                );
            }
            chariox_kernel::logging::error_with_fields(
                "daemon.startup",
                "could not write the kernel pid file",
                serde_json::json!({ "error": error.to_string() }),
            );
            None
        }
    };
    let bootstrap_started = Instant::now();
    let app = DaemonApp::bootstrap(config)?;
    chariox_kernel::logging::info_with_fields(
        "daemon.startup",
        "daemon app bootstrapped",
        serde_json::json!({
            "bootstrap_ms": bootstrap_started.elapsed().as_millis(),
            "process_elapsed_ms": process_started.elapsed().as_millis(),
        }),
    );

    app.warm_device_caches();
    chariox_kernel::logging::info("daemon.main", app.startup_message());
    let result = app.run_on_boot_listener(boot_listener, unix_listener).await;
    #[cfg(unix)]
    if let Some(error) = chariox_kernel::hot_reload::finish() {
        // Everything already stopped as for a restart: exit as failed, so the
        // supervisor starts the installed program as after any restart.
        chariox_kernel::logging::error_with_fields(
            "hot_reload",
            "the new kernel program could not start; exiting for a restart",
            serde_json::json!({ "error": error }),
        );
        drop(_kernel_pid_file);
        std::process::exit(1);
    }
    result
}
