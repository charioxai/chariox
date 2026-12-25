use crate::runtime::bounded_process::BoundedChildExt as _;
#[cfg(unix)]
use std::io::{self, BufReader, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::fd::{AsRawFd, RawFd};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};

use chrono::Utc;
use rand::distributions::{Alphanumeric, DistString};

use crate::error::DaemonError;

use super::cloud::BootstrapCloudClient;
use super::kernel_cgroup::KernelCgroup;
use super::release::VerifiedRelease;
use super::state::{BootstrapConfig, BootstrapReceipt};
use super::{
    jittered, ManagedProviderTopology, PendingConfirmation, MANAGED_PROVIDER_TOPOLOGY_ENV,
    PATH1_KERNEL_SLICE_BROKER_ENVS, PATH1_SHARED_HOST_SELECTOR_ENVS,
};
#[cfg(test)]
use super::{managed_provider_topology, state::BootstrapReceiptStatus};

const MIN_RESTART_DELAY: Duration = Duration::from_secs(1);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(30);
const MIN_CONFIRM_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_CONFIRM_RETRY_DELAY: Duration = Duration::from_secs(30);
const MAX_CONFIRMATION_WAIT: Duration = Duration::from_secs(10 * 60);
const STABLE_RUNTIME: Duration = Duration::from_secs(30);
const BROKER_SOCKET_ENV: &str = "CHARIOX_SLICE_DOCKER_BROKER_SOCKET";
#[cfg(unix)]
const BROKER_FD_ENV: &str = "CHARIOX_SLICE_DOCKER_BROKER_FD";
#[cfg(unix)]
const BROKER_REQUIRED_ENV: &str = "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED";
const DEFAULT_MANAGED_SLICE_SERVICE_ROOT: &str = "/var/lib/chariox-slice-share";
const DEFAULT_MANAGED_SLICE_PUBLICATION_ROOT: &str = "/var/lib/chariox-slice-share/slices";
#[cfg(unix)]
const MAX_BROKER_FRAME_BYTES: usize = 12 * 1024 * 1024;
#[cfg(unix)]
const BROKER_WRITE_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(unix)]
struct BrokerLease {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}
#[cfg(unix)]
static BROKER_LEASE: OnceLock<Mutex<Option<BrokerLease>>> = OnceLock::new();

pub(super) fn initialize_managed_docker_broker() {
    #[cfg(unix)]
    {
        let Some(socket) = std::env::var_os(BROKER_SOCKET_ENV) else {
            return;
        };
        let broker_lease_is_safe = make_process_nondumpable();
        let lease = BROKER_LEASE.get_or_init(|| Mutex::new(None));
        let mut lease = lease
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // The broker removes its unclaimed listener after six seconds. Waiting
        // longer ensures no endpoint can appear after bootstrap starts a
        // provider-capable kernel.
        for _ in 0..80 {
            match UnixStream::connect(&socket) {
                Ok(stream) => {
                    if broker_lease_is_safe && configure_broker_stream_deadlines(&stream).is_ok() {
                        let Ok(reader) = stream.try_clone() else {
                            return;
                        };
                        monitor_broker_lease(stream.try_clone().ok());
                        *lease = Some(BrokerLease {
                            reader: BufReader::new(reader),
                            writer: stream,
                        });
                    }
                    return;
                }
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}

#[cfg(unix)]
fn configure_broker_stream_deadlines(stream: &UnixStream) -> io::Result<()> {
    // Response lifetime belongs to the broker operation owner. A healthy build
    // or archive may be silent; EOF and the lease monitor still detect loss.
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(Some(BROKER_WRITE_TIMEOUT))
}

#[cfg(target_os = "linux")]
fn make_process_nondumpable() -> bool {
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0 }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn make_process_nondumpable() -> bool {
    true
}

// The kernel this supervisor runs: a reload (SIGUSR2, the unit's
// `ExecReload`) is forwarded to it, which replaces its program in place.
static KERNEL_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static RELOAD_FORWARDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn forward_reload(_: libc::c_int) {
    use std::sync::atomic::Ordering;
    let pid = KERNEL_PID.load(Ordering::SeqCst);
    // Only the kernel child itself: never 0, 1 or a process group.
    if pid > 1 {
        RELOAD_FORWARDED.store(true, Ordering::SeqCst);
        unsafe { libc::kill(pid, libc::SIGUSR2) };
    }
}

#[cfg(unix)]
fn forward_reloads_to_the_kernel() {
    let handler: extern "C" fn(libc::c_int) = forward_reload;
    unsafe { libc::signal(libc::SIGUSR2, handler as libc::sighandler_t) };
}

pub(super) struct KernelRun {
    status: ExitStatus,
    runtime: Duration,
}

pub(super) fn supervise_kernel(
    config: &BootstrapConfig,
    release: &VerifiedRelease,
    mut confirmation: Option<PendingConfirmation>,
    cloud: &impl BootstrapCloudClient,
    topology: ManagedProviderTopology,
) -> Result<(), DaemonError> {
    let mut restart_delay = MIN_RESTART_DELAY;
    #[cfg(unix)]
    forward_reloads_to_the_kernel();
    loop {
        let started_at = Instant::now();
        let run = run_kernel_once(config, release, &mut confirmation, cloud, topology);
        // A reloaded kernel ran the release `current` names now: verify that
        // release again before starting it.
        if RELOAD_FORWARDED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        match run {
            Ok(run) => {
                if run.runtime >= STABLE_RUNTIME {
                    restart_delay = MIN_RESTART_DELAY;
                }
                crate::logging::warn_with_fields(
                    "managed_bootstrap.kernel_exit",
                    "managed kernel exited; supervisor will restart it",
                    serde_json::json!({
                        "status": run.status.code(),
                        "restart_delay_ms": restart_delay.as_millis(),
                    }),
                );
            }
            Err(error) => crate::logging::warn_with_fields(
                "managed_bootstrap.kernel_spawn_failed",
                "managed kernel run failed; supervisor will retry",
                serde_json::json!({
                    "error": error.to_string(),
                    "restart_delay_ms": restart_delay.as_millis(),
                }),
            ),
        }
        if started_at.elapsed() >= STABLE_RUNTIME {
            restart_delay = MIN_RESTART_DELAY;
        }
        thread::sleep(jittered(restart_delay));
        restart_delay = restart_delay.saturating_mul(2).min(MAX_RESTART_DELAY);
    }
}

pub(super) fn run_kernel_once(
    config: &BootstrapConfig,
    release: &VerifiedRelease,
    confirmation: &mut Option<PendingConfirmation>,
    cloud: &impl BootstrapCloudClient,
    topology: ManagedProviderTopology,
) -> Result<KernelRun, DaemonError> {
    use std::sync::atomic::Ordering;
    let started_at = Instant::now();
    let (mut child, mut _kernel_cgroup) = spawn_kernel_with_cgroup(config, release, topology)?;
    if confirmation.is_some() {
        await_relay_ready_confirmation(config, &mut child, confirmation, cloud)?;
        terminate_child(&mut child)?;
        drop(_kernel_cgroup);
        let next = spawn_kernel_with_cgroup(config, release, topology)?;
        child = next.0;
        _kernel_cgroup = next.1;
    }
    KERNEL_PID.store(child.id() as i32, Ordering::SeqCst);
    let status = crate::runtime::bounded_process::supervise(&mut child);
    KERNEL_PID.store(0, Ordering::SeqCst);
    drop(_kernel_cgroup);
    let status =
        status.map_err(|error| supervisor_error(&format!("wait for managed kernel: {error}")))?;
    Ok(KernelRun {
        status,
        runtime: started_at.elapsed(),
    })
}

fn spawn_kernel_with_cgroup(
    config: &BootstrapConfig,
    release: &VerifiedRelease,
    topology: ManagedProviderTopology,
) -> Result<(Child, Option<KernelCgroup>), DaemonError> {
    spawn_kernel_with_handoff_and_cgroup(config, release, topology)
        .map(|(child, _, cgroup)| (child, cgroup))
}

#[cfg(test)]
fn spawn_kernel(
    config: &BootstrapConfig,
    release: &VerifiedRelease,
    topology: ManagedProviderTopology,
) -> Result<Child, DaemonError> {
    spawn_kernel_with_handoff(config, release, topology).map(|(child, _)| child)
}

#[cfg(test)]
fn spawn_kernel_with_handoff(
    config: &BootstrapConfig,
    release: &VerifiedRelease,
    topology: ManagedProviderTopology,
) -> Result<(Child, Option<i32>), DaemonError> {
    spawn_kernel_with_handoff_and_cgroup(config, release, topology).map(|(child, fd, cgroup)| {
        if let Some(cgroup) = cgroup {
            cgroup.detach_for_child();
        }
        (child, fd)
    })
}

fn spawn_kernel_with_handoff_and_cgroup(
    config: &BootstrapConfig,
    release: &VerifiedRelease,
    topology: ManagedProviderTopology,
) -> Result<(Child, Option<i32>, Option<KernelCgroup>), DaemonError> {
    let receipt = BootstrapReceipt::read(&config.receipt_path)?.ok_or_else(|| {
        supervisor_error("managed bootstrap receipt is missing before kernel launch")
    })?;
    let managed_repository_root = receipt.managed_repository_root()?;
    let machine_purpose = receipt.machine_purpose();
    let (isolation_root, service_root, publication_root) = match topology {
        ManagedProviderTopology::Path1 => (None, None, None),
        ManagedProviderTopology::SharedHost => {
            let (service_root, publication_root) = managed_slice_boundaries_for_kernel()?;
            (
                Some(
                    std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT")
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(|| {
                            config.chariox_home.join("managed-context").join("kernel")
                        }),
                ),
                service_root,
                publication_root,
            )
        }
    };
    // `release` is verified before this launch path is reached. Resolve the
    // ordinary provider PATH before preparing launch credentials.
    let provider_path = if topology == ManagedProviderTopology::Path1 {
        Some(super::provider_path::resolve_login_path(
            &config.process_home,
        ))
    } else {
        None
    };
    // Path 1 providers use the ordinary HOME; only the shared host keeps a provider home.
    let provider_home = match topology {
        ManagedProviderTopology::Path1 => None,
        ManagedProviderTopology::SharedHost => Some(prepare_managed_provider_home(config)?),
    };
    let local_auth_path = prepare_kernel_local_auth_file(config)?;
    let mut command = Command::new(&release.kernel_binary);
    // The verified file runs, named by its installed path: a hot reload
    // starts what that path names then, the release an upgrade activated.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::arg0(&mut command, &config.kernel_binary);
    command
        .current_dir(&config.process_home)
        // This supervisor starts the kernel again after any exit: the kernel's wedge watchdog
        // (row 678) may exit for a restart only when something will start it again.
        .env("CHARIOX_KERNEL_SUPERVISOR", "the managed kernel supervisor")
        .env("HOME", &config.process_home)
        .env("CHARIOX_HOME", &config.chariox_home)
        .env(super::MANAGED_REPOSITORY_ROOT_ENV, managed_repository_root)
        .env_remove("CHARIOX_MANAGED_PROVIDER_HOME")
        .env(
            crate::runtime_transport::KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV,
            &local_auth_path,
        )
        .env(
            "CHARIOX_MANAGED_VAULT_PATH",
            config.chariox_home.join("vault").join("vault.json"),
        )
        .env("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &config.receipt_path)
        .env("CHARIOX_KERNEL_HOST", &config.kernel_host)
        .env("CHARIOX_KERNEL_PORT", config.kernel_port.to_string())
        .env(MANAGED_PROVIDER_TOPOLOGY_ENV, topology.as_str())
        .env_remove(super::MANAGED_KERNEL_PURPOSE_ENV)
        .env_remove("CHARIOX_DAEMON_ID")
        .env_remove("CHARIOX_MACHINE_ID")
        .env_remove("CHARIOX_RELAY_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if machine_purpose == super::ManagedKernelPurpose::OffloadJob {
        command.env(super::MANAGED_KERNEL_PURPOSE_ENV, machine_purpose.as_str());
    }
    if let Some(provider_path) = provider_path {
        command
            .env("PATH", provider_path)
            .env_remove("LD_PRELOAD")
            .env_remove("BASH_ENV")
            .env_remove("ENV");
    }
    if let Some(provider_home) = provider_home {
        command.env("CHARIOX_MANAGED_PROVIDER_HOME", provider_home);
    }
    if let Some(isolation_root) = isolation_root {
        command
            .env("CHARIOX_CAPABILITY_ISOLATION_ROOT", isolation_root)
            .env("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
    }
    if let Some(service_root) = service_root.as_ref() {
        command.env(
            crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV,
            service_root,
        );
    } else {
        command.env_remove(crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV);
    }
    if let Some(publication_root) = publication_root {
        command.env(
            crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            publication_root,
        );
    } else {
        command.env_remove(crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV);
    }
    let spawn_result = spawn_with_broker_lease(&mut command, topology);
    let (mut child, handed_off_fd, kernel_cgroup) = match spawn_result {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_file(&local_auth_path);
            return Err(supervisor_error(&format!("start managed kernel: {error}")));
        }
    };
    wait_for_local_auth_consumption(&mut child, &local_auth_path)?;
    Ok((child, handed_off_fd, kernel_cgroup))
}

fn configured_managed_slice_boundary(
    name: &str,
) -> Result<Option<std::path::PathBuf>, DaemonError> {
    let Some(raw) = std::env::var_os(name).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(raw);
    if !path.is_absolute() || path == std::path::Path::new("/") {
        return Err(supervisor_error(&format!(
            "{name} must be an absolute non-root path"
        )));
    }
    Ok(Some(path))
}

fn broker_share_root_from_socket() -> Option<std::path::PathBuf> {
    let socket = std::env::var_os(BROKER_SOCKET_ENV)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)?;
    if !socket.is_absolute() {
        return None;
    }
    socket
        .parent()?
        .parent()?
        .parent()
        .map(std::path::Path::to_path_buf)
}

fn path1_managed_slice_root_from_broker_socket() -> Option<std::path::PathBuf> {
    broker_share_root_from_socket().map(|share_root| share_root.join("slices"))
}

fn managed_slice_boundaries_for_kernel(
) -> Result<(Option<std::path::PathBuf>, Option<std::path::PathBuf>), DaemonError> {
    let mut service_root =
        configured_managed_slice_boundary(crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV)?;
    let mut publication_root =
        configured_managed_slice_boundary(crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV)?;
    let slice_root = std::env::var_os("CHARIOX_SLICE_ROOT")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from);
    let broker_share_root = broker_share_root_from_socket();

    // This compatibility derivation happens in the supervisor while the
    // service still has its socket configuration. The kernel isolation policy
    // receives the resulting invariant and never derives publication scope
    // from transport availability after the handoff.
    if service_root.is_none() {
        service_root = broker_share_root.clone();
    }
    if publication_root.is_none() {
        if let (Some(slice_root), Some(broker_share_root)) =
            (slice_root.as_ref(), broker_share_root.as_ref())
        {
            if slice_root.parent() == Some(broker_share_root.as_path()) {
                publication_root = Some(slice_root.clone());
            }
        }
    }

    // Safe compatibility for the original host layout when no broker socket
    // is available (the required-fallback path).
    if publication_root.is_none()
        && slice_root.as_deref()
            == Some(std::path::Path::new(DEFAULT_MANAGED_SLICE_PUBLICATION_ROOT))
    {
        publication_root = Some(std::path::PathBuf::from(
            DEFAULT_MANAGED_SLICE_PUBLICATION_ROOT,
        ));
    }
    if service_root.is_none()
        && publication_root.as_deref()
            == Some(std::path::Path::new(DEFAULT_MANAGED_SLICE_PUBLICATION_ROOT))
    {
        service_root = Some(std::path::PathBuf::from(DEFAULT_MANAGED_SLICE_SERVICE_ROOT));
    }
    Ok((service_root, publication_root))
}

fn prepare_managed_provider_home(
    config: &BootstrapConfig,
) -> Result<std::path::PathBuf, DaemonError> {
    let path = std::env::var_os("CHARIOX_MANAGED_PROVIDER_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            config
                .chariox_home
                .parent()
                .unwrap_or(&config.chariox_home)
                .join("provider-home")
        });
    if !path.is_absolute()
        || path == std::path::Path::new("/")
        || path == config.chariox_home
        || path.starts_with(&config.chariox_home)
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(supervisor_error(
            "managed provider HOME must be absolute and separate from kernel state",
        ));
    }
    // Row 1028: the variable can name any directory of the machine. A system directory is
    // refused, and a directory that was already there is used as it is or refused, never changed.
    crate::config::refuse_system_directory("CHARIOX_MANAGED_PROVIDER_HOME", &path)
        .map_err(|refusal| supervisor_error(&refusal))?;
    crate::private_directory::create(&path)
        .map_err(|error| supervisor_error(&format!("create managed provider HOME: {error}")))?;
    let metadata = std::fs::symlink_metadata(&path)
        .map_err(|error| supervisor_error(&format!("inspect managed provider HOME: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(supervisor_error(
            "managed provider HOME must be a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Others who can write to it could replace a provider's settings or login.
        let mode = metadata.permissions().mode();
        if mode & 0o022 != 0 && mode & 0o1000 == 0 {
            return Err(supervisor_error(&format!(
                "managed provider HOME `{}` can be written by other users (mode {:o}) and the kernel does not change a directory it did not create; make it private yourself (chmod 700) or remove it",
                path.display(),
                mode & 0o7777
            )));
        }
    }
    Ok(path)
}

fn prepare_kernel_local_auth_file(
    config: &BootstrapConfig,
) -> Result<std::path::PathBuf, DaemonError> {
    let root = config.chariox_home.join("managed-runtime-auth");
    let token = Alphanumeric.sample_string(&mut rand::thread_rng(), 64);
    let path = root.join(format!(
        "kernel-{}-{}.token",
        std::process::id(),
        Alphanumeric.sample_string(&mut rand::thread_rng(), 16)
    ));
    crate::config::write_private_file(&path, token.as_bytes()).map_err(|error| {
        supervisor_error(&format!("write managed kernel local auth token: {error}"))
    })?;
    Ok(path)
}

fn wait_for_local_auth_consumption(
    child: &mut Child,
    path: &std::path::Path,
) -> Result<(), DaemonError> {
    for _ in 0..200 {
        if !path.exists() {
            return Ok(());
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|error| supervisor_error(&format!("poll managed kernel startup: {error}")))?
        {
            let _ = std::fs::remove_file(path);
            return Err(supervisor_error(&format!(
                "managed kernel exited before consuming local auth: {status}"
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = terminate_child(child);
    let _ = std::fs::remove_file(path);
    Err(supervisor_error(
        "managed kernel did not consume its local auth token",
    ))
}

pub(super) fn spawn_with_broker_lease(
    command: &mut Command,
    topology: ManagedProviderTopology,
) -> std::io::Result<(Child, Option<i32>, Option<KernelCgroup>)> {
    if topology == ManagedProviderTopology::Path1 {
        // Path-1 removes provider-sandbox selectors and every inherited slice
        // transport value. The kernel's slice broker is a separate capability:
        // restore only the derived scope here, then hand off a private FD below.
        for name in PATH1_SHARED_HOST_SELECTOR_ENVS {
            command.env_remove(name);
        }
        for name in PATH1_KERNEL_SLICE_BROKER_ENVS {
            command.env_remove(name);
        }
        if let Some(slice_root) = path1_managed_slice_root_from_broker_socket() {
            command.env("CHARIOX_SLICE_ROOT", slice_root);
        }
    }

    let mut kernel_cgroup = KernelCgroup::prepare_for_spawn();
    if let Some(cgroup) = kernel_cgroup.as_ref() {
        cgroup.attach(command);
    }

    #[cfg(unix)]
    {
        let lease = BROKER_LEASE.get_or_init(|| Mutex::new(None));
        if lease
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
        {
            let (kernel_stream, proxy_stream) = UnixStream::pair()?;
            let fd: RawFd = kernel_stream.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            if flags < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            command
                .env_remove(BROKER_SOCKET_ENV)
                .env_remove(BROKER_REQUIRED_ENV)
                .env(BROKER_FD_ENV, fd.to_string());
            let proxy = thread::spawn(move || {
                if let Err(error) = proxy_kernel_broker(proxy_stream, lease) {
                    crate::logging::warn_with_fields(
                        "managed_bootstrap.slice_broker_lost",
                        "managed slice broker lease failed; bootstrap will restart",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                    std::process::exit(1);
                }
            });
            let spawned = command.spawn();
            if let Some(cgroup) = kernel_cgroup.as_mut() {
                cgroup.release_procs();
            }
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
            drop(kernel_stream);
            if spawned.is_err() {
                let _ = proxy.join();
            }
            return spawned.map(|child| (child, Some(fd), kernel_cgroup));
        }
    }
    command
        .env_remove(BROKER_SOCKET_ENV)
        .env_remove(BROKER_FD_ENV)
        .env(BROKER_REQUIRED_ENV, "1");
    let spawned = command.spawn();
    if let Some(cgroup) = kernel_cgroup.as_mut() {
        cgroup.release_procs();
    }
    spawned.map(|child| (child, None, kernel_cgroup))
}

#[cfg(all(test, unix))]
pub(super) fn clear_test_broker_lease() {
    let lease = BROKER_LEASE.get_or_init(|| Mutex::new(None));
    *lease
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

#[cfg(unix)]
fn monitor_broker_lease(stream: Option<UnixStream>) {
    let Some(stream) = stream else { return };
    thread::spawn(move || {
        let mut descriptor = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLHUP | libc::POLLERR | libc::POLLNVAL,
            revents: 0,
        };
        loop {
            let result = unsafe { libc::poll(&mut descriptor, 1, -1) };
            if result > 0
                && descriptor.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
            {
                crate::logging::warn_with_fields(
                    "managed_bootstrap.slice_broker_lost",
                    "managed slice broker lease closed; bootstrap will restart",
                    serde_json::json!({}),
                );
                std::process::exit(1);
            }
            if result < 0 && std::io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                std::process::exit(1);
            }
        }
    });
}

#[cfg(unix)]
fn proxy_kernel_broker(
    local: UnixStream,
    backend: &'static Mutex<Option<BrokerLease>>,
) -> io::Result<()> {
    let mut local_reader = BufReader::new(local.try_clone()?);
    let mut local_writer = local;
    loop {
        let request = match read_broker_frame(&mut local_reader) {
            Ok(Some(request)) => request,
            Ok(None) | Err(_) => return Ok(()),
        };
        let response = {
            let mut backend = backend
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(connection) = backend.as_mut() else {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "slice broker unavailable",
                ));
            };
            let response = (|| {
                connection.writer.write_all(&request)?;
                connection.writer.flush()?;
                read_broker_frame(&mut connection.reader)?.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::UnexpectedEof, "slice broker closed")
                })
            })();
            if response.is_err() {
                *backend = None;
            }
            response?
        };
        // The backend response is always consumed before observing a dead kernel.
        // This prevents a later kernel generation from receiving a stale response.
        if local_writer.write_all(&response).is_err() || local_writer.flush().is_err() {
            return Ok(());
        }
    }
}

#[cfg(unix)]
fn read_broker_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0_u8; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    let payload_len = u32::from_be_bytes(header) as usize;
    if payload_len == 0 || payload_len > MAX_BROKER_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "broker frame is invalid",
        ));
    }
    let mut frame = Vec::with_capacity(4 + payload_len);
    frame.extend_from_slice(&header);
    frame.resize(4 + payload_len, 0);
    reader.read_exact(&mut frame[4..])?;
    Ok(Some(frame))
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn write_path1_broker_kernel_probe(
    kernel_binary: &std::path::Path,
    result: &std::path::Path,
) {
    use std::os::unix::fs::PermissionsExt;

    fn shell_quote(path: &std::path::Path) -> String {
        format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
    }

    let harness = std::env::current_exe().expect("test harness executable should be available");
    let script = format!(
        "#!/bin/sh\nexport CHARIOX_TEST_PATH1_BROKER_RESULT={}\nexec {} path1_broker_kernel_child_probe --nocapture --test-threads=1\n",
        shell_quote(result),
        shell_quote(&harness),
    );
    std::fs::write(kernel_binary, script).expect("broker kernel probe wrapper should be written");
    std::fs::set_permissions(kernel_binary, std::fs::Permissions::from_mode(0o755))
        .expect("broker kernel probe wrapper should be executable");
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn round_trip_path1_test_broker(peer: &mut UnixStream) -> io::Result<Vec<u8>> {
    peer.set_read_timeout(Some(Duration::from_secs(2)))?;
    peer.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(peer.try_clone()?);
    let request = read_broker_frame(&mut reader)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "kernel closed before broker request",
        )
    })?;
    thread::sleep(Duration::from_millis(150));
    let mut response = (b"path1-kernel-ack".len() as u32).to_be_bytes().to_vec();
    response.extend_from_slice(b"path1-kernel-ack");
    peer.write_all(&response)?;
    peer.flush()?;
    Ok(request)
}

#[cfg(feature = "test-group-surface")]
#[cfg(all(test, unix))]
mod broker_proxy_tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc;

    #[cfg(target_os = "linux")]
    fn provider_fd_probe_script() -> &'static str {
        concat!(
            r#"test -z "${CHARIOX_SLICE_DOCKER_BROKER_SOCKET-}" || exit 24; "#,
            r#"test -z "${CHARIOX_SLICE_DOCKER_BROKER_FD-}" || exit 25; "#,
            r#"test -z "${CHARIOX_SLICE_DOCKER_BROKER_REQUIRED-}" || exit 26; "#,
            r#"test -z "${CHARIOX_SLICE_ROOT-}" || exit 27; "#,
            r#"for entry in /proc/$$/fd/*; do
                target=$(/usr/bin/readlink "$entry" 2>/dev/null || :)
                [ "$target" = "$1" ] && exit 23
            done; exit 0"#,
        )
    }

    #[cfg(target_os = "linux")]
    fn run_provider_fd_probe(
        target: &str,
        injected_env: Option<(&str, &str)>,
        inherit_target_fd: bool,
    ) -> ExitStatus {
        let open_fd = if inherit_target_fd {
            format!("exec 9<{};\n", shell_quote(target))
        } else {
            String::new()
        };
        let script = format!("{open_fd}{}", provider_fd_probe_script());
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(script)
            .arg("provider-fd-probe")
            .arg(target)
            .env_clear();
        if let Some((name, value)) = injected_env {
            command.env(name, value);
        }
        command.status().expect("shell probe fixture should start")
    }

    #[cfg(target_os = "linux")]
    fn shell_quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "'\\''"))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn provider_fd_probe_succeeds_without_leaks_and_rejects_injected_socket_or_env() {
        let target = std::env::current_exe()
            .expect("test executable path should be available")
            .canonicalize()
            .expect("probe target fixture should be canonical")
            .to_string_lossy()
            .into_owned();

        assert!(run_provider_fd_probe(&target, None, false).success());
        assert_eq!(run_provider_fd_probe(&target, None, true).code(), Some(23));
        for (name, expected_code) in [
            (BROKER_SOCKET_ENV, 24),
            (BROKER_FD_ENV, 25),
            (BROKER_REQUIRED_ENV, 26),
            ("CHARIOX_SLICE_ROOT", 27),
        ] {
            assert_eq!(
                run_provider_fd_probe(&target, Some((name, "injected")), false).code(),
                Some(expected_code),
                "injected {name} must fail the provider boundary probe",
            );
        }
    }

    fn restore_env(name: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    /// Row 1028: `CHARIOX_MANAGED_PROVIDER_HOME` can name any directory of the machine.
    #[test]
    fn an_existing_managed_provider_home_is_used_as_it_is_or_refused_never_changed() {
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = crate::test_support::TestTempDir::new("managed-provider-home");
        let home = root.join("home");
        let config = BootstrapConfig {
            process_home: home.clone(),
            chariox_home: home.join(".chariox"),
            envelope_path: root.join("managed-bootstrap.json"),
            receipt_path: root.join("bootstrap-receipt.json"),
            manifest_path: root.join("release-manifest.json"),
            signature_path: root.join("release-manifest.sig"),
            public_key_path: root.join("release-public-key"),
            kernel_binary: root.join("bin/kernel"),
            kernel_host: "127.0.0.1".to_string(),
            kernel_port: 43118,
        };
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        let set_mode = |path: &std::path::Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let previous = std::env::var_os("CHARIOX_MANAGED_PROVIDER_HOME");

        let existing = root.join("existing-provider-home");
        std::fs::create_dir(&existing).unwrap();
        set_mode(&existing, 0o755);
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &existing);
        assert_eq!(prepare_managed_provider_home(&config).unwrap(), existing);
        assert_eq!(mode(&existing), 0o755);

        set_mode(&existing, 0o777);
        let refusal = prepare_managed_provider_home(&config)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("does not change a directory it did not create"),
            "{refusal}"
        );
        assert_eq!(mode(&existing), 0o777);

        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", "/tmp");
        let refusal = prepare_managed_provider_home(&config)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("a system directory"), "{refusal}");

        let created = root.join("created/provider-home");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &created);
        assert_eq!(prepare_managed_provider_home(&config).unwrap(), created);
        assert_eq!(mode(&created), 0o700);

        restore_env("CHARIOX_MANAGED_PROVIDER_HOME", previous);
    }

    #[test]
    fn managed_provider_topology_is_explicit_and_fail_closed() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let previous = std::env::var_os(MANAGED_PROVIDER_TOPOLOGY_ENV);

        std::env::remove_var(MANAGED_PROVIDER_TOPOLOGY_ENV);
        assert!(managed_provider_topology()
            .expect_err("missing topology must fail closed")
            .to_string()
            .contains("explicitly set"));
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "unknown");
        assert!(managed_provider_topology()
            .expect_err("unknown topology must fail closed")
            .to_string()
            .contains("must be path1 or shared_host"));
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "path1");
        assert_eq!(
            managed_provider_topology().unwrap(),
            ManagedProviderTopology::Path1
        );
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");
        assert_eq!(
            managed_provider_topology().unwrap(),
            ManagedProviderTopology::SharedHost
        );

        restore_env(MANAGED_PROVIDER_TOPOLOGY_ENV, previous);
    }

    #[test]
    fn managed_and_path1_kernel_children_keep_their_launch_boundaries_separate() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        clear_test_broker_lease();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-supervisor-boundary-contract-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let home = root.join("home");
        let kernel = root.join("bin/kernel");
        let fallback_record = root.join("fallback.env");
        let fd_record = root.join("fd.env");
        let path1_record = root.join("path1.env");
        let service_root = root.join("relocated-share");
        let publication_root = service_root.join("configured-publications");
        std::fs::create_dir_all(kernel.parent().expect("kernel parent"))
            .expect("kernel parent should exist");
        std::fs::create_dir_all(&home).expect("kernel home should exist");
        std::fs::create_dir_all(&publication_root).expect("publication root should exist");
        let script = r##"#!/bin/sh
{
  printf 'home=%s\n' "${HOME-}"
  printf 'chariox_home=%s\n' "${CHARIOX_HOME-}"
  printf 'repository_root=%s\n' "${CHARIOX_MANAGED_REPOSITORY_ROOT-}"
  printf 'cwd=%s\n' "$(pwd)"
  printf 'path=%s\n' "${PATH-<unset>}"
  printf 'topology=%s\n' "${CHARIOX_MANAGED_PROVIDER_TOPOLOGY-<unset>}"
  printf 'capability_root=%s\n' "${CHARIOX_CAPABILITY_ISOLATION_ROOT-<unset>}"
  printf 'provider_isolation=%s\n' "${CHARIOX_MANAGED_PROVIDER_ISOLATION-<unset>}"
  printf 'provider_isolation_active=%s\n' "${CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE-<unset>}"
  printf 'provider_bwrap=%s\n' "${CHARIOX_MANAGED_PROVIDER_BWRAP-<unset>}"
  printf 'vault=%s\n' "${CHARIOX_MANAGED_VAULT_PATH-}"
  printf 'service=%s\n' "${CHARIOX_MANAGED_SLICE_SERVICE_ROOT-<unset>}"
  printf 'publication=%s\n' "${CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT-<unset>}"
  printf 'socket=%s\n' "${CHARIOX_SLICE_DOCKER_BROKER_SOCKET-<unset>}"
  printf 'fd=%s\n' "${CHARIOX_SLICE_DOCKER_BROKER_FD-<unset>}"
  printf 'required=%s\n' "${CHARIOX_SLICE_DOCKER_BROKER_REQUIRED-<unset>}"
  printf 'slice_root=%s\n' "${CHARIOX_SLICE_ROOT-<unset>}"
} > "$CHARIOX_ENV_RECORD"
rm -f -- "$CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE"
"##;
        std::fs::write(&kernel, script).expect("kernel fixture should write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o755))
                .expect("kernel fixture should be executable");
        }

        let previous_service = std::env::var_os(crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV);
        let previous_publication =
            std::env::var_os(crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV);
        let previous_slice_root = std::env::var_os("CHARIOX_SLICE_ROOT");
        let previous_socket = std::env::var_os(BROKER_SOCKET_ENV);
        let previous_fd = std::env::var_os(BROKER_FD_ENV);
        let previous_required = std::env::var_os(BROKER_REQUIRED_ENV);
        let previous_topology = std::env::var_os(MANAGED_PROVIDER_TOPOLOGY_ENV);
        let previous_capability_root = std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT");
        let previous_provider_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        let previous_provider_isolation_active =
            std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE");
        let previous_provider_bwrap = std::env::var_os("CHARIOX_MANAGED_PROVIDER_BWRAP");
        let previous_record = std::env::var_os("CHARIOX_ENV_RECORD");
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");
        std::env::set_var(
            crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV,
            &service_root,
        );
        std::env::set_var(
            crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            &publication_root,
        );
        std::env::set_var("CHARIOX_SLICE_ROOT", &publication_root);
        std::env::set_var(
            BROKER_SOCKET_ENV,
            service_root.join(".private-control/control/control.sock"),
        );
        std::env::remove_var(BROKER_FD_ENV);
        std::env::remove_var(BROKER_REQUIRED_ENV);
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");

        let config = BootstrapConfig {
            process_home: home.clone(),
            chariox_home: home.join(".chariox"),
            envelope_path: root.join("managed-bootstrap.json"),
            receipt_path: root.join("bootstrap-receipt.json"),
            manifest_path: root.join("release-manifest.json"),
            signature_path: root.join("release-manifest.sig"),
            public_key_path: root.join("release-public-key"),
            kernel_binary: kernel.clone(),
            kernel_host: "127.0.0.1".to_string(),
            kernel_port: 43118,
        };
        let release = VerifiedRelease {
            digest: "test".to_string(),
            kernel_binary: kernel,
        };
        BootstrapReceipt {
            schema_version: 2,
            status: BootstrapReceiptStatus::Confirmed,
            environment_id: "managed-env-1".to_string(),
            machine_id: "managed-machine-1".to_string(),
            kernel_id: "managed-kernel-1".to_string(),
            generation: 1,
            relay_public_key: "managed-public-key".to_string(),
            runtime_release_digest: format!("sha256:{}", "a".repeat(64)),
            managed_repository_root: Some("/srv/managed workspaces".to_string()),
            confirmed_at: Some("2026-09-20T20:00:00Z".to_string()),
            context_plan: None,
            purpose: None,
        }
        .persist(&config.receipt_path)
        .expect("managed receipt should persist");

        // No broker lease exercises the required-fallback path. The
        // supervisor strips transport variables, but the explicit service
        // boundary must still be present in the child environment.
        let lease = BROKER_LEASE.get_or_init(|| Mutex::new(None));
        assert!(lease.lock().expect("broker lease").is_none());
        std::env::set_var("CHARIOX_ENV_RECORD", &fallback_record);
        let mut child = spawn_kernel(&config, &release, ManagedProviderTopology::SharedHost)
            .expect("fallback kernel should spawn");
        child.wait().expect("fallback kernel should exit");
        let fallback = std::fs::read_to_string(&fallback_record).expect("fallback env record");
        let canonical_home = home
            .canonicalize()
            .expect("kernel home should canonicalize");
        assert!(fallback.contains(&format!("home={}\n", home.display())));
        assert!(fallback.contains(&format!(
            "chariox_home={}\n",
            home.join(".chariox").display()
        )));
        assert!(fallback.contains(&format!("cwd={}\n", canonical_home.display())));
        assert!(fallback.contains("repository_root=/srv/managed workspaces\n"));
        assert!(fallback.contains(&format!(
            "vault={}\n",
            home.join(".chariox/vault/vault.json").display()
        )));
        assert!(fallback.contains("topology=shared_host\n"));
        assert!(fallback.contains("provider_isolation=1\n"));
        assert!(fallback.contains(&format!("service={}\n", service_root.display())));
        assert!(fallback.contains(&format!("publication={}\n", publication_root.display())));
        assert!(fallback.contains("socket=<unset>\n"));
        assert!(fallback.contains("fd=<unset>\n"));
        assert!(fallback.contains("required=1\n"));

        // Install a test-only broker lease and run the same real supervisor
        // spawn path. This is the production FD handoff shape: the socket is
        // removed, an inherited FD is supplied, and policy remains separate.
        let (backend, _backend_peer) = UnixStream::pair().expect("broker lease pair");
        let backend_reader = backend.try_clone().expect("broker reader clone");
        *lease.lock().expect("broker lease") = Some(BrokerLease {
            reader: BufReader::new(backend_reader),
            writer: backend,
        });
        std::env::set_var("CHARIOX_ENV_RECORD", &fd_record);
        let handed_off_fd = {
            let (mut child, handed_off_fd) =
                spawn_kernel_with_handoff(&config, &release, ManagedProviderTopology::SharedHost)
                    .expect("FD kernel should spawn");
            child.wait().expect("FD kernel should exit");
            handed_off_fd.expect("broker lease should hand off an FD")
        };
        let fd = std::fs::read_to_string(&fd_record).expect("FD env record");
        assert!(fd.contains(&format!("service={}\n", service_root.display())));
        assert!(fd.contains(&format!("publication={}\n", publication_root.display())));
        assert!(fd.contains("socket=<unset>\n"));
        assert!(fd.contains(&format!("fd={handed_off_fd}\n")));
        assert!(fd.contains("required=<unset>\n"));
        *lease.lock().expect("broker lease") = None;

        // With no active broker lease, a Path-1 kernel still starts on the
        // ordinary boundary and receives only a required-broker marker plus
        // the slice scope derived from the configured broker endpoint.
        std::fs::write(home.join(".profile"), "export PATH='relative:/usr/bin:'\n")
            .expect("Path-1 login profile should be written");
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "path1");
        std::env::set_var(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            root.join("stale-capability-root"),
        );
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE", "1");
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_BWRAP", "/usr/bin/bwrap");
        std::env::set_var(
            crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV,
            &service_root,
        );
        std::env::set_var(
            crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            &publication_root,
        );
        std::env::set_var("CHARIOX_SLICE_ROOT", &publication_root);
        std::env::set_var(
            BROKER_SOCKET_ENV,
            service_root.join(".broker-private/control/control.sock"),
        );
        std::env::set_var(BROKER_FD_ENV, "99");
        std::env::set_var(BROKER_REQUIRED_ENV, "1");
        std::env::set_var("CHARIOX_ENV_RECORD", &path1_record);
        let mut child = spawn_kernel(&config, &release, ManagedProviderTopology::Path1)
            .expect("Path-1 kernel should spawn");
        child.wait().expect("Path-1 kernel should exit");
        let path1 = std::fs::read_to_string(&path1_record).expect("Path-1 env record");
        assert!(path1.contains(&format!("home={}\n", home.display())));
        assert!(path1.contains(&format!(
            "chariox_home={}\n",
            home.join(".chariox").display()
        )));
        assert!(path1.contains(&format!("cwd={}\n", canonical_home.display())));
        assert!(path1.contains("path=relative:/usr/bin:\n"));
        assert!(path1.contains("repository_root=/srv/managed workspaces\n"));
        assert!(path1.contains("topology=path1\n"));
        assert!(path1.contains("capability_root=<unset>\n"));
        assert!(path1.contains("provider_isolation=<unset>\n"));
        assert!(path1.contains("provider_isolation_active=<unset>\n"));
        assert!(path1.contains("provider_bwrap=<unset>\n"));
        assert!(path1.contains("service=<unset>\n"));
        assert!(path1.contains("publication=<unset>\n"));
        assert!(path1.contains("socket=<unset>\n"));
        assert!(path1.contains("fd=<unset>\n"));
        assert!(path1.contains("required=1\n"));
        assert!(path1.contains(&format!(
            "slice_root={}\n",
            service_root.join("slices").display()
        )));

        #[cfg(target_os = "linux")]
        {
            // Path-1 uses the same reviewed kernel-only broker lease; the kernel
            // consumes it before an ordinary provider child is spawned.
            let (path1_backend, mut path1_broker_peer) =
                UnixStream::pair().expect("Path-1 broker pair");
            path1_backend
                .set_read_timeout(Some(Duration::from_millis(40)))
                .unwrap();
            configure_broker_stream_deadlines(&path1_backend).unwrap();
            let path1_reader = path1_backend
                .try_clone()
                .expect("Path-1 broker reader clone");
            *lease.lock().expect("broker lease") = Some(BrokerLease {
                reader: BufReader::new(path1_reader),
                writer: path1_backend,
            });
            std::env::set_var(
                BROKER_SOCKET_ENV,
                "/var/lib/chariox-slice-share/.broker-private/control/control.sock",
            );
            std::env::remove_var(BROKER_FD_ENV);
            std::env::remove_var(BROKER_REQUIRED_ENV);
            std::fs::write(
                home.join(".profile"),
                concat!(
                    "/bin/sh -c 'i=0; while [ \"$i\" -lt 1000 ]; do ",
                    "printf x || :; printf x >> \"$HOME/writer-heartbeat\"; ",
                    "/bin/sleep 0.02; i=$((i + 1)); done' &\n",
                    "export PATH='relative:/usr/bin:'\n",
                ),
            )
            .expect("Path-1 broker login profile should be written");
            write_path1_broker_kernel_probe(&config.kernel_binary, &path1_record);
            let (mut child, path1_fd) =
                spawn_kernel_with_handoff(&config, &release, ManagedProviderTopology::Path1)
                    .expect("Path-1 kernel should start with its broker lease");
            let path1_fd = path1_fd.expect("Path-1 kernel should receive a broker FD");
            assert_eq!(
                round_trip_path1_test_broker(&mut path1_broker_peer)
                    .expect("Path-1 kernel should use its broker FD"),
                frame(b"path1-kernel-probe")
            );
            let status = child.wait().expect("Path-1 broker kernel should exit");
            assert!(status.success(), "Path-1 broker kernel failed: {status}");
            assert!(
                lease.lock().unwrap().is_some(),
                "delayed handoff response must retain the supervisor lease"
            );
            let path1_broker = std::fs::read_to_string(&path1_record)
                .expect("Path-1 broker env record should exist");
            assert!(path1_broker.contains(&format!("home={}\n", home.display())));
            assert!(path1_broker.contains(&format!(
                "chariox_home={}\n",
                home.join(".chariox").display()
            )));
            assert!(path1_broker.contains("repository_root=/srv/managed workspaces\n"));
            assert!(path1_broker.contains("topology=path1\n"));
            let observed_path = path1_broker
                .lines()
                .find_map(|line| line.strip_prefix("path="))
                .expect("Path-1 broker PATH should be captured");
            let expected_fallback_path = format!(
                "{}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                home.join(".local/bin").display()
            );
            assert_eq!(
                observed_path, expected_fallback_path,
                "background profile writer should force the bounded probe fallback; actual PATH: {observed_path:?}"
            );
            assert!(path1_broker.contains("slice_root=/var/lib/chariox-slice-share/slices\n"));
            assert!(path1_broker.contains("capability_root=<unset>\n"));
            assert!(path1_broker.contains("provider_isolation=<unset>\n"));
            assert!(path1_broker.contains("provider_isolation_active=<unset>\n"));
            assert!(path1_broker.contains("provider_bwrap=<unset>\n"));
            assert!(path1_broker.contains("service=<unset>\n"));
            assert!(path1_broker.contains("publication=<unset>\n"));
            assert!(path1_broker.contains("broker_socket=<unset>\n"));
            assert!(path1_broker.contains(&format!("broker_fd_initial={path1_fd}\n")));
            assert!(path1_broker.contains("broker_fd=<consumed>\n"));
            assert!(path1_broker.contains("broker_required=<unset>\n"));
            assert!(path1_broker.contains("fd_cloexec=true\n"));
            assert!(path1_broker.contains("broker_round_trip=true\n"));
            assert!(path1_broker.contains("provider_fd_inherited=false\n"));
            *lease.lock().expect("broker lease") = None;
            drop(path1_broker_peer);
        }

        restore_env(
            crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV,
            previous_service,
        );
        restore_env(
            crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            previous_publication,
        );
        restore_env("CHARIOX_SLICE_ROOT", previous_slice_root);
        restore_env(BROKER_SOCKET_ENV, previous_socket);
        restore_env(BROKER_FD_ENV, previous_fd);
        restore_env(BROKER_REQUIRED_ENV, previous_required);
        restore_env(MANAGED_PROVIDER_TOPOLOGY_ENV, previous_topology);
        restore_env(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            previous_capability_root,
        );
        restore_env(
            "CHARIOX_MANAGED_PROVIDER_ISOLATION",
            previous_provider_isolation,
        );
        restore_env(
            "CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE",
            previous_provider_isolation_active,
        );
        restore_env("CHARIOX_MANAGED_PROVIDER_BWRAP", previous_provider_bwrap);
        restore_env("CHARIOX_ENV_RECORD", previous_record);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    struct Path1ConfirmationCloud {
        relay_ready_marker: std::path::PathBuf,
    }

    #[cfg(target_os = "linux")]
    impl BootstrapCloudClient for Path1ConfirmationCloud {
        fn exchange(
            &self,
            _: &str,
            _: &super::super::cloud::ExchangeRequest,
        ) -> Result<super::super::cloud::ExchangeResponse, DaemonError> {
            panic!("confirmation restart must not exchange credentials")
        }

        fn confirm(
            &self,
            _: &str,
            _: &super::super::cloud::ConfirmRequest,
        ) -> Result<super::super::cloud::ConfirmResponse, DaemonError> {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !self.relay_ready_marker.exists() {
                if Instant::now() >= deadline {
                    return Err(DaemonError::LocalTransport {
                        operation: "test managed bootstrap confirm",
                        message: "probe kernel did not reach the relay-ready handshake".to_string(),
                    });
                }
                thread::sleep(Duration::from_millis(10));
            }
            Ok(super::super::cloud::ConfirmResponse {
                confirmed: true,
                observed_state: "awaiting_context".to_string(),
                managed_repository_root: None,
            })
        }

        fn report_runtime_identity(
            &self,
            _: &str,
            _: &super::super::runtime_identity::ManagedKernelRuntimeIdentityReport,
        ) -> Result<super::super::cloud::RuntimeIdentityReportResponse, DaemonError> {
            panic!("confirmation restart must not report runtime identity")
        }
    }

    #[cfg(target_os = "linux")]
    fn path1_confirmation_capture_script() -> String {
        let mut script = String::from(
            "#!/bin/sh\n\
             set -eu\n\
             capture=\"${CHARIOX_TEST_PATH1_CONFIRM_CAPTURE:?}\"\n\
             if /bin/mkdir \"$capture.first\" 2>/dev/null; then generation=1; else generation=2; fi\n\
             record=\"$capture.$generation\"\n\
             {\n\
               printf 'home=%s\\n' \"${HOME-<unset>}\"\n\
               printf 'path=%s\\n' \"${PATH-<unset>}\"\n\
               printf 'cwd=%s\\n' \"$(pwd)\"\n\
               printf 'chariox_home=%s\\n' \"${CHARIOX_HOME-<unset>}\"\n\
               printf 'repository_root=%s\\n' \"${CHARIOX_MANAGED_REPOSITORY_ROOT-<unset>}\"\n\
               printf 'topology=%s\\n' \"${CHARIOX_MANAGED_PROVIDER_TOPOLOGY-<unset>}\"\n\
               printf 'provider_home=%s\\n' \"${CHARIOX_MANAGED_PROVIDER_HOME-<unset>}\"\n\
               printf 'vault=%s\\n' \"${CHARIOX_MANAGED_VAULT_PATH-<unset>}\"\n",
        );
        for name in PATH1_SHARED_HOST_SELECTOR_ENVS
            .iter()
            .chain(PATH1_KERNEL_SLICE_BROKER_ENVS)
        {
            script.push_str(&format!(
                "  printf '{name}=%s\\n' \"${{{name}-<unset>}}\"\n"
            ));
        }
        script.push_str(
            "} > \"$record.tmp\"\n\
             /bin/mv \"$record.tmp\" \"$record\"\n\
             rm -f -- \"$CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE\"\n\
             : > \"$record.relay-ready\"\n\
             if [ \"$generation\" = 1 ]; then exec /bin/sleep 5; fi\n",
        );
        script
    }

    #[cfg(target_os = "linux")]
    fn confirmation_test_envelope(
        runtime_release_digest: &str,
    ) -> super::super::state::ManagedBootstrapEnvelope {
        super::super::state::ManagedBootstrapEnvelope {
            schema_version: 1,
            control_plane_url: "https://cloud.example.test".to_string(),
            environment_id: "environment-1".to_string(),
            token: format!("mkboot_{}", "b".repeat(40)),
            redeemed_grant_binding_digest: None,
            expires_at: "2026-09-23T00:00:00Z".to_string(),
            runtime_release_digest: runtime_release_digest.to_string(),
            managed_repository_root: None,
            confirmation_evidence: None,
            authority_data: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn persist_confirmation_test_envelope(
        path: &std::path::Path,
        envelope: &super::super::state::ManagedBootstrapEnvelope,
    ) {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": envelope.schema_version,
            "controlPlaneUrl": &envelope.control_plane_url,
            "environmentId": &envelope.environment_id,
            "token": &envelope.token,
            "expiresAt": &envelope.expires_at,
            "runtimeReleaseDigest": &envelope.runtime_release_digest,
            "managedRepositoryRoot": &envelope.managed_repository_root,
        }))
        .expect("confirmation envelope fixture should serialize");
        std::fs::write(path, bytes).expect("confirmation envelope fixture should persist");
    }

    #[cfg(target_os = "linux")]
    fn assert_path1_confirmation_capture(
        path: &std::path::Path,
        process_home: &std::path::Path,
        chariox_home: &std::path::Path,
        path_value: &str,
    ) {
        let observed =
            std::fs::read_to_string(path).expect("confirmation child should record its boundary");
        for expected in [
            format!("home={}\n", process_home.display()),
            format!("path={path_value}\n"),
            format!("cwd={}\n", process_home.display()),
            format!("chariox_home={}\n", chariox_home.display()),
            "repository_root=/home/chariox\n".to_string(),
            "topology=path1\n".to_string(),
            "provider_home=<unset>\n".to_string(),
            "CHARIOX_SLICE_ROOT=/var/lib/chariox-slice-share/slices\n".to_string(),
            "CHARIOX_SLICE_DOCKER_BROKER_SOCKET=<unset>\n".to_string(),
            "CHARIOX_SLICE_DOCKER_BROKER_FD=<unset>\n".to_string(),
            "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED=1\n".to_string(),
            format!(
                "vault={}\n",
                chariox_home.join("vault/vault.json").display()
            ),
        ] {
            assert!(
                observed.contains(&expected),
                "missing `{}` from {}: {observed}",
                expected.trim(),
                path.display()
            );
        }
        for name in PATH1_SHARED_HOST_SELECTOR_ENVS {
            // Without a broker lease, spawn_with_broker_lease marks the child
            // broker-required (fail closed) instead of inheriting the parent's
            // value; every other selector must be scrubbed.
            let expected = if *name == BROKER_REQUIRED_ENV {
                "1"
            } else {
                "<unset>"
            };
            assert!(
                observed.contains(&format!("{name}={expected}\n")),
                "confirmation child inherited {name}: {observed}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    struct ConfirmationFixtureRoot(std::path::PathBuf);

    #[cfg(target_os = "linux")]
    impl Drop for ConfirmationFixtureRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(target_os = "linux")]
    struct Path1TestEnvironment(Vec<(&'static str, Option<std::ffi::OsString>)>);

    #[cfg(target_os = "linux")]
    impl Path1TestEnvironment {
        fn capture(names: &[&'static str]) -> Self {
            Self(
                names
                    .iter()
                    .map(|name| (*name, std::env::var_os(name)))
                    .collect(),
            )
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for Path1TestEnvironment {
        fn drop(&mut self) {
            for (name, value) in self.0.drain(..) {
                restore_env(name, value);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn path1_confirmation_restart_reapplies_ordinary_boundary() {
        crate::test_support::isolated_env_test!();
        use std::os::unix::fs::PermissionsExt;

        let _env = crate::env_lock::lock();
        clear_test_broker_lease();
        let root = std::env::temp_dir().join(format!(
            "chariox-path1-confirmation-boundary-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _fixture_root = ConfirmationFixtureRoot(root.clone());
        let process_home = root.join("home");
        let chariox_home = process_home.join(".chariox");
        let provider_home = root.join("provider-home");
        let kernel_binary = root.join("bin/chariox-kernel");
        let capture = root.join("kernel-boundary");
        std::fs::create_dir_all(&chariox_home).expect("Path-1 test HOME should exist");
        std::fs::create_dir_all(kernel_binary.parent().expect("kernel parent should exist"))
            .expect("kernel parent should be created");
        std::fs::write(&kernel_binary, path1_confirmation_capture_script())
            .expect("confirmation probe kernel should be written");
        std::fs::set_permissions(&kernel_binary, std::fs::Permissions::from_mode(0o755))
            .expect("confirmation probe kernel should be executable");

        let config = BootstrapConfig {
            process_home: process_home.clone(),
            chariox_home: chariox_home.clone(),
            envelope_path: root.join("managed-bootstrap.json"),
            receipt_path: chariox_home.join("managed/bootstrap-receipt.json"),
            manifest_path: root.join("release-manifest.json"),
            signature_path: root.join("release-manifest.sig"),
            public_key_path: root.join("release-public-key"),
            kernel_binary: kernel_binary.clone(),
            kernel_host: "127.0.0.1".to_string(),
            kernel_port: 43118,
        };
        let runtime_release_digest = format!("sha256:{}", "c".repeat(64));
        let receipt = BootstrapReceipt {
            schema_version: 1,
            status: BootstrapReceiptStatus::Exchanged,
            environment_id: "environment-1".to_string(),
            machine_id: "machine-1".to_string(),
            kernel_id: "kernel-1".to_string(),
            generation: 1,
            relay_public_key: "relay-public-key".to_string(),
            runtime_release_digest: runtime_release_digest.clone(),
            managed_repository_root: None,
            confirmed_at: None,
            context_plan: None,
            purpose: None,
        };
        receipt
            .persist(&config.receipt_path)
            .expect("exchanged receipt should persist");
        let receipt = BootstrapReceipt::read(&config.receipt_path)
            .expect("exchanged receipt should be valid")
            .expect("exchanged receipt should exist");
        let envelope = confirmation_test_envelope(&runtime_release_digest);
        persist_confirmation_test_envelope(&config.envelope_path, &envelope);
        let profile = crate::config::PersistedCloudRelayProfile {
            machine_credential: Some(format!("mcred_{}", "a".repeat(40))),
            ..crate::config::PersistedCloudRelayProfile::default()
        };
        let mut confirmation = Some(PendingConfirmation {
            envelope,
            receipt,
            profile,
        });
        let release = VerifiedRelease {
            digest: runtime_release_digest,
            kernel_binary,
        };
        let path_value = format!(
            "{}/profile-tools:{}/.local/bin:{}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            process_home.display(),
            process_home.display(),
            process_home.display(),
        );
        std::fs::write(
            process_home.join(".profile"),
            format!("export PATH='{path_value}'\n"),
        )
        .expect("test login profile should set the provider PATH");
        let mut environment_names = PATH1_SHARED_HOST_SELECTOR_ENVS.to_vec();
        environment_names.extend(PATH1_KERNEL_SLICE_BROKER_ENVS.iter().copied());
        environment_names.extend([
            "HOME",
            "PATH",
            "CHARIOX_TEST_PATH1_CONFIRM_CAPTURE",
            "CHARIOX_MANAGED_PROVIDER_HOME",
            "CHARIOX_MANAGED_VAULT_PATH",
            MANAGED_PROVIDER_TOPOLOGY_ENV,
        ]);
        let environment = Path1TestEnvironment::capture(&environment_names);
        for name in PATH1_SHARED_HOST_SELECTOR_ENVS {
            std::env::set_var(name, "contaminated-shared-host-selector");
        }
        std::env::set_var(
            BROKER_SOCKET_ENV,
            "/var/lib/chariox-slice-share/.broker-private/control/control.sock",
        );
        std::env::set_var("CHARIOX_SLICE_ROOT", root.join("stale-slice-root"));
        std::env::set_var(BROKER_FD_ENV, "99");
        std::env::set_var(BROKER_REQUIRED_ENV, "stale-required");
        std::env::set_var("HOME", root.join("stale-home"));
        std::env::set_var("PATH", &path_value);
        std::env::set_var("CHARIOX_TEST_PATH1_CONFIRM_CAPTURE", &capture);
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &provider_home);
        std::env::set_var("CHARIOX_MANAGED_VAULT_PATH", "/stale/managed-vault.json");
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "path1");

        let cloud = Path1ConfirmationCloud {
            relay_ready_marker: std::path::PathBuf::from(format!(
                "{}.1.relay-ready",
                capture.display()
            )),
        };
        let run = run_kernel_once(
            &config,
            &release,
            &mut confirmation,
            &cloud,
            ManagedProviderTopology::Path1,
        );

        drop(environment);
        let run = run.expect("Path-1 confirmation restart should complete");
        assert!(
            run.status.success(),
            "replacement kernel failed: {}",
            run.status
        );
        assert!(confirmation.is_none());
        assert!(!config.envelope_path.exists());
        assert_eq!(
            BootstrapReceipt::read(&config.receipt_path)
                .expect("confirmed receipt should decode")
                .expect("confirmed receipt should remain")
                .status,
            BootstrapReceiptStatus::Confirmed
        );
        for generation in [1, 2] {
            assert_path1_confirmation_capture(
                &std::path::PathBuf::from(format!("{}.{generation}", capture.display())),
                &process_home,
                &chariox_home,
                &path_value,
            );
        }
    }

    fn bounded_stream(stream: &UnixStream) {
        let timeout = Some(Duration::from_secs(2));
        stream.set_read_timeout(timeout).unwrap();
        stream.set_write_timeout(timeout).unwrap();
    }

    fn spawn_bounded<T: Send + 'static>(
        run: impl FnOnce() -> T + Send + 'static,
    ) -> (mpsc::Receiver<T>, thread::JoinHandle<()>) {
        let (sender, receiver) = mpsc::sync_channel(1);
        let handle = thread::spawn(move || {
            let result = run();
            let _ = sender.send(result);
        });
        (receiver, handle)
    }

    fn finish_bounded<T>(receiver: mpsc::Receiver<T>, handle: thread::JoinHandle<()>) -> T {
        let result = receiver
            .recv_timeout(Duration::from_secs(3))
            .expect("broker proxy test thread timed out");
        handle.join().expect("broker proxy test thread panicked");
        result
    }

    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(payload);
        frame
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn path1_broker_kernel_child_probe() {
        let Some(result_path) = std::env::var_os("CHARIOX_TEST_PATH1_BROKER_RESULT") else {
            return;
        };
        use std::os::fd::{FromRawFd, RawFd};

        let inherited_fd = std::env::var(BROKER_FD_ENV)
            .expect("kernel probe must receive a broker FD")
            .parse::<RawFd>()
            .expect("broker FD should be numeric");
        if let Some(local_auth_path) =
            std::env::var_os(crate::runtime_transport::KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV)
        {
            std::fs::remove_file(local_auth_path).expect("kernel probe should consume local auth");
        }

        crate::slice::initialize_managed_docker_broker();
        assert!(crate::slice::managed_docker_broker_configured());
        for name in [BROKER_SOCKET_ENV, BROKER_FD_ENV, BROKER_REQUIRED_ENV] {
            assert!(
                std::env::var_os(name).is_none(),
                "kernel broker initializer must scrub {name}"
            );
        }
        let flags = unsafe { libc::fcntl(inherited_fd, libc::F_GETFD) };
        assert!(flags >= 0, "kernel broker FD should remain open");
        assert_ne!(
            flags & libc::FD_CLOEXEC,
            0,
            "kernel broker FD must be close-on-exec"
        );
        let socket_target = std::fs::read_link(format!("/proc/self/fd/{inherited_fd}"))
            .expect("kernel broker FD should resolve through procfs")
            .to_string_lossy()
            .into_owned();
        assert!(socket_target.starts_with("socket:["));

        let duplicate = unsafe { libc::fcntl(inherited_fd, libc::F_DUPFD_CLOEXEC, 0) };
        assert!(
            duplicate >= 0,
            "kernel should be able to duplicate the broker FD"
        );
        let mut broker = unsafe { UnixStream::from_raw_fd(duplicate) };
        broker
            .write_all(&frame(b"path1-kernel-probe"))
            .expect("kernel should write through its broker FD");
        broker.flush().expect("kernel broker request should flush");
        assert_eq!(
            read_broker_frame(&mut broker).expect("kernel should read broker response"),
            Some(frame(b"path1-kernel-ack"))
        );
        drop(broker);

        let provider_probe = provider_fd_probe_script();
        let provider_child = crate::provider::managed_isolated_utility_command(
            "/bin/sh",
            vec![
                "-c".to_string(),
                provider_probe.to_string(),
                "provider-fd-probe".to_string(),
                socket_target,
            ],
            std::collections::BTreeMap::new(),
            None,
            "Path-1 broker FD inheritance probe",
        )
        .expect("production provider launch seam should prepare an ordinary child")
        .status()
        .expect("ordinary provider child should start");
        assert!(
            provider_child.success(),
            "provider child inherited the kernel broker socket"
        );

        let value = |name: &str| std::env::var(name).unwrap_or_else(|_| "<unset>".to_string());
        let observed = format!(
            "home={}\nchariox_home={}\nrepository_root={}\ntopology={}\npath={}\nslice_root={}\ncapability_root={}\nprovider_isolation={}\nprovider_isolation_active={}\nprovider_bwrap={}\nservice={}\npublication={}\nbroker_socket=<unset>\nbroker_fd_initial={}\nbroker_fd=<consumed>\nbroker_required=<unset>\nfd_cloexec=true\nbroker_round_trip=true\nprovider_fd_inherited=false\n",
            value("HOME"),
            value("CHARIOX_HOME"),
            value(super::super::MANAGED_REPOSITORY_ROOT_ENV),
            value(super::MANAGED_PROVIDER_TOPOLOGY_ENV),
            value("PATH"),
            value("CHARIOX_SLICE_ROOT"),
            value("CHARIOX_CAPABILITY_ISOLATION_ROOT"),
            value("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
            value("CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE"),
            value("CHARIOX_MANAGED_PROVIDER_BWRAP"),
            value("CHARIOX_MANAGED_SLICE_SERVICE_ROOT"),
            value("CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT"),
            inherited_fd,
        );
        std::fs::write(result_path, observed).expect("kernel probe boundary should be recorded");
    }

    #[test]
    fn framed_reader_accepts_split_headers_and_payloads_and_rejects_limits() {
        let expected = frame(br#"{"kind":"docker"}"#);
        for capacity in 1..=expected.len() {
            let cursor = Cursor::new(expected.clone());
            let mut reader = BufReader::with_capacity(capacity, cursor);
            assert_eq!(
                read_broker_frame(&mut reader).unwrap(),
                Some(expected.clone())
            );
            assert_eq!(read_broker_frame(&mut reader).unwrap(), None);
        }
        let mut zero = Cursor::new(0_u32.to_be_bytes());
        assert_eq!(
            read_broker_frame(&mut zero).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut large = Cursor::new(((MAX_BROKER_FRAME_BYTES + 1) as u32).to_be_bytes());
        assert_eq!(
            read_broker_frame(&mut large).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut partial = Cursor::new([0_u8, 0, 0, 4, b'a']);
        assert_eq!(
            read_broker_frame(&mut partial).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn proxy_discards_partial_generation_and_drains_lost_response() {
        let (backend_client, broker) = UnixStream::pair().unwrap();
        bounded_stream(&backend_client);
        bounded_stream(&broker);
        let backend_reader = backend_client.try_clone().unwrap();
        let backend: &'static Mutex<Option<BrokerLease>> =
            Box::leak(Box::new(Mutex::new(Some(BrokerLease {
                reader: BufReader::new(backend_reader),
                writer: backend_client,
            }))));
        let (broker_result, broker_thread) = spawn_bounded(move || {
            let mut reader = BufReader::new(broker.try_clone().unwrap());
            let mut writer = broker;
            for response in [b"first".as_slice(), b"second".as_slice()] {
                let request = read_broker_frame(&mut reader).unwrap().unwrap();
                assert!(request.len() > 4);
                writer.write_all(&frame(response)).unwrap();
                writer.flush().unwrap();
            }
        });

        let (mut killed_kernel, first_proxy) = UnixStream::pair().unwrap();
        bounded_stream(&killed_kernel);
        bounded_stream(&first_proxy);
        let (first_result, first) =
            spawn_bounded(move || proxy_kernel_broker(first_proxy, backend));
        killed_kernel.write_all(&frame(b"request-one")).unwrap();
        drop(killed_kernel);
        assert!(finish_bounded(first_result, first).is_ok());

        let (mut partial_kernel, partial_proxy) = UnixStream::pair().unwrap();
        bounded_stream(&partial_kernel);
        bounded_stream(&partial_proxy);
        let (partial_result, partial) =
            spawn_bounded(move || proxy_kernel_broker(partial_proxy, backend));
        partial_kernel.write_all(&[0, 0, 0, 8, b'x']).unwrap();
        drop(partial_kernel);
        assert!(finish_bounded(partial_result, partial).is_ok());

        let (mut next_kernel, next_proxy) = UnixStream::pair().unwrap();
        bounded_stream(&next_kernel);
        bounded_stream(&next_proxy);
        let (next_result, next) = spawn_bounded(move || proxy_kernel_broker(next_proxy, backend));
        next_kernel.write_all(&frame(b"request-two")).unwrap();
        let mut response_reader = BufReader::new(next_kernel.try_clone().unwrap());
        assert_eq!(
            read_broker_frame(&mut response_reader).unwrap(),
            Some(frame(b"second"))
        );
        drop(response_reader);
        drop(next_kernel);
        assert!(finish_bounded(next_result, next).is_ok());
        finish_bounded(broker_result, broker_thread);
    }

    // MP-08/MP-11: exercise the actual supervisor response seam, not just
    // the downstream kernel socket. An inherited timeout must be cleared too.
    #[test]
    fn supervisor_broker_waits_for_healthy_runtime_archive_and_build_responses() {
        let (backend_client, mut broker) = UnixStream::pair().unwrap();
        backend_client
            .set_read_timeout(Some(Duration::from_millis(40)))
            .unwrap();
        configure_broker_stream_deadlines(&backend_client).unwrap();
        assert_eq!(backend_client.read_timeout().unwrap(), None);
        assert_eq!(
            backend_client.write_timeout().unwrap(),
            Some(Duration::from_secs(30))
        );
        let backend_reader = backend_client.try_clone().unwrap();
        let backend: &'static Mutex<Option<BrokerLease>> =
            Box::leak(Box::new(Mutex::new(Some(BrokerLease {
                reader: BufReader::new(backend_reader),
                writer: backend_client,
            }))));
        let (broker_result, broker_thread) = spawn_bounded(move || {
            for request in [
                b"runtime".as_slice(),
                b"archive".as_slice(),
                b"build".as_slice(),
            ] {
                assert_eq!(
                    read_broker_frame(&mut broker).unwrap(),
                    Some(frame(request))
                );
                thread::sleep(Duration::from_millis(150));
                broker.write_all(&frame(request)).unwrap();
            }
            // Retain the lease while the kernel's proxy generation settles.
            broker
        });
        let (mut kernel, proxy) = UnixStream::pair().unwrap();
        bounded_stream(&kernel);
        let (proxy_result, proxy_thread) =
            spawn_bounded(move || proxy_kernel_broker(proxy, backend));
        for request in [
            b"runtime".as_slice(),
            b"archive".as_slice(),
            b"build".as_slice(),
        ] {
            kernel.write_all(&frame(request)).unwrap();
            assert_eq!(
                read_broker_frame(&mut kernel).unwrap(),
                Some(frame(request))
            );
            assert!(
                backend.lock().unwrap().is_some(),
                "healthy response must retain lease"
            );
        }
        drop(kernel);
        assert!(finish_bounded(proxy_result, proxy_thread).is_ok());
        let broker = finish_bounded(broker_result, broker_thread);
        assert!(backend.lock().unwrap().is_some());
        drop(broker);
        *backend.lock().unwrap() = None;
    }

    #[test]
    fn supervisor_broker_drops_lease_on_response_eof() {
        let (backend_client, mut broker) = UnixStream::pair().unwrap();
        configure_broker_stream_deadlines(&backend_client).unwrap();
        let backend_reader = backend_client.try_clone().unwrap();
        let backend: &'static Mutex<Option<BrokerLease>> =
            Box::leak(Box::new(Mutex::new(Some(BrokerLease {
                reader: BufReader::new(backend_reader),
                writer: backend_client,
            }))));
        let (broker_result, broker_thread) = spawn_bounded(move || {
            assert!(read_broker_frame(&mut broker).unwrap().is_some());
            drop(broker);
        });
        let (mut kernel, proxy) = UnixStream::pair().unwrap();
        bounded_stream(&kernel);
        let (proxy_result, proxy_thread) =
            spawn_bounded(move || proxy_kernel_broker(proxy, backend));
        kernel
            .write_all(&frame(b"request-without-response"))
            .unwrap();
        let error =
            finish_bounded(proxy_result, proxy_thread).expect_err("EOF must lose the lease");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(backend.lock().unwrap().is_none());
        finish_bounded(broker_result, broker_thread);
    }
}

fn await_relay_ready_confirmation(
    config: &BootstrapConfig,
    child: &mut Child,
    confirmation: &mut Option<PendingConfirmation>,
    cloud: &impl BootstrapCloudClient,
) -> Result<(), DaemonError> {
    let started_at = Instant::now();
    let mut retry_delay = MIN_CONFIRM_RETRY_DELAY;
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| supervisor_error(&format!("inspect managed kernel: {error}")))?
        {
            return Err(supervisor_error(&format!(
                "managed kernel exited before relay-ready confirmation with status {status}"
            )));
        }
        let pending = confirmation
            .as_ref()
            .ok_or_else(|| supervisor_error("managed confirmation state disappeared"))?;
        match pending.confirm(config, cloud, Utc::now()) {
            Ok(()) => {
                confirmation.take();
                return Ok(());
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "managed_bootstrap.confirm_pending",
                    "managed kernel is not relay-ready; confirmation will retry",
                    serde_json::json!({
                        "error": error.to_string(),
                        "retry_delay_ms": retry_delay.as_millis(),
                    }),
                );
            }
        }
        if started_at.elapsed() >= MAX_CONFIRMATION_WAIT {
            terminate_child(child)?;
            return Err(supervisor_error(
                "managed kernel did not establish relay presence before the confirmation deadline",
            ));
        }
        thread::sleep(jittered(retry_delay));
        retry_delay = retry_delay.saturating_mul(2).min(MAX_CONFIRM_RETRY_DELAY);
    }
}

fn terminate_child(child: &mut Child) -> Result<(), DaemonError> {
    if child
        .try_wait()
        .map_err(|error| supervisor_error(&format!("inspect managed kernel before stop: {error}")))?
        .is_some()
    {
        return Ok(());
    }
    if let Err(kill_error) = child.kill() {
        if child
            .try_wait()
            .map_err(|error| {
                supervisor_error(&format!(
                    "inspect managed kernel after stop failure ({kill_error}): {error}"
                ))
            })?
            .is_some()
        {
            return Ok(());
        }
        return Err(supervisor_error(&format!(
            "stop managed kernel before operational restart: {kill_error}"
        )));
    }
    child
        .bounded_wait()
        .map_err(|error| supervisor_error(&format!("reap stopped managed kernel: {error}")))?;
    Ok(())
}

fn supervisor_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "supervise managed kernel",
        message: message.to_string(),
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(all(test, target_os = "linux"))]
mod reload_tests {
    use super::*;

    /// MP-08: `systemctl reload` of the bootstrap unit reaches the managed
    /// kernel, which then replaces its program with what its installed path
    /// names; once it exits, the supervisor verifies that release again.
    #[test]
    fn a_reload_reaches_the_kernel_started_by_its_installed_path() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        clear_test_broker_lease();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-supervisor-reload-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let home = root.join("home");
        let release_kernel = root.join("releases/one/chariox-kernel");
        let installed = root.join("bin/chariox-kernel");
        let record = root.join("kernel.record");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(release_kernel.parent().unwrap()).unwrap();
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        // A real program sees the argv[0] it was started with (a script sees
        // its own path): bash, which runs BASH_ENV first.
        std::fs::copy("/bin/bash", &release_kernel).unwrap();
        let startup = root.join("kernel-startup.sh");
        std::fs::write(
            &startup,
            r#"rm -f -- "$CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE"
trap 'echo reloaded >> "$CHARIOX_KERNEL_RECORD"; exit 0' USR2
echo "$0" > "$CHARIOX_KERNEL_RECORD"
while :; do sleep 0.05; done
"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(&release_kernel, &installed).unwrap();
        let config = BootstrapConfig {
            process_home: home.clone(),
            chariox_home: home.join(".chariox"),
            envelope_path: root.join("managed-bootstrap.json"),
            receipt_path: root.join("bootstrap-receipt.json"),
            manifest_path: root.join("release-manifest.json"),
            signature_path: root.join("release-manifest.sig"),
            public_key_path: root.join("release-public-key"),
            kernel_binary: installed.clone(),
            kernel_host: "127.0.0.1".to_string(),
            kernel_port: 43118,
        };
        // Release verification resolves the installed path to the release file.
        let release = VerifiedRelease {
            digest: "test".to_string(),
            kernel_binary: release_kernel,
        };
        BootstrapReceipt {
            schema_version: 2,
            status: BootstrapReceiptStatus::Confirmed,
            environment_id: "managed-env-1".to_string(),
            machine_id: "managed-machine-1".to_string(),
            kernel_id: "managed-kernel-1".to_string(),
            generation: 1,
            relay_public_key: "managed-public-key".to_string(),
            runtime_release_digest: format!("sha256:{}", "a".repeat(64)),
            managed_repository_root: Some("/srv/managed workspaces".to_string()),
            confirmed_at: Some("2026-09-20T20:00:00Z".to_string()),
            context_plan: None,
            purpose: None,
        }
        .persist(&config.receipt_path)
        .unwrap();
        let service_root = root.join("share");
        let publication_root = service_root.join("slices");
        std::fs::create_dir_all(&publication_root).unwrap();
        std::env::set_var("CHARIOX_KERNEL_RECORD", &record);
        std::env::set_var("BASH_ENV", &startup);
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "shared_host");
        std::env::set_var(
            crate::provider::MANAGED_SLICE_SERVICE_ROOT_ENV,
            &service_root,
        );
        std::env::set_var(
            crate::provider::MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            &publication_root,
        );
        std::env::set_var("CHARIOX_SLICE_ROOT", &publication_root);
        std::env::set_var(
            BROKER_SOCKET_ENV,
            service_root.join(".private-control/control/control.sock"),
        );
        std::env::remove_var(BROKER_FD_ENV);
        std::env::remove_var(BROKER_REQUIRED_ENV);
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", "1");

        let supervisor = std::thread::spawn(move || {
            supervise_kernel(
                &config,
                &release,
                None,
                &super::super::cloud::HttpBootstrapCloudClient::default(),
                ManagedProviderTopology::SharedHost,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while std::fs::read_to_string(&record)
            .unwrap_or_default()
            .is_empty()
        {
            assert!(Instant::now() < deadline, "the kernel did not start");
            thread::sleep(Duration::from_millis(20));
        }
        // The kernel writes its record as soon as it has consumed its auth
        // token, which can be before the supervisor has registered it as the
        // reload target; a reload sent in that gap is dropped and the join
        // below would never return.
        while KERNEL_PID.load(std::sync::atomic::Ordering::SeqCst) <= 1 {
            assert!(
                Instant::now() < deadline,
                "the supervisor did not register the kernel"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            std::fs::read_to_string(&record).unwrap().trim(),
            installed.display().to_string(),
            "the kernel must be named by its installed path"
        );
        let own = std::process::id() as libc::pid_t;
        assert!(own > 1);
        unsafe { libc::kill(own, libc::SIGUSR2) };
        supervisor
            .join()
            .unwrap()
            .expect("the supervisor returns to verify the release again");
        assert!(std::fs::read_to_string(&record)
            .unwrap()
            .ends_with("reloaded\n"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn supervisor_sets_offload_kernel_purpose_only_for_offload_job_receipts() {
        use crate::managed_bootstrap::{ManagedKernelPurpose, MANAGED_KERNEL_PURPOSE_ENV};
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        clear_test_broker_lease();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-supervisor-purpose-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let home = root.join("home");
        let kernel = root.join("bin/chariox-kernel");
        let output = root.join("purpose.txt");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(kernel.parent().unwrap()).unwrap();
        std::fs::write(
            &kernel,
            format!(
                "#!/bin/sh\nrm -f -- \"$CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE\"\nprintf 'purpose=%s\\n' \"${{CHARIOX_MANAGED_KERNEL_PURPOSE-<unset>}}\" > \"{}\"\n",
                output.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&kernel, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let config = BootstrapConfig {
            process_home: home.clone(),
            chariox_home: home.join(".chariox"),
            envelope_path: root.join("managed-bootstrap.json"),
            receipt_path: root.join("bootstrap-receipt.json"),
            manifest_path: root.join("release-manifest.json"),
            signature_path: root.join("release-manifest.sig"),
            public_key_path: root.join("release-public-key"),
            kernel_binary: kernel.clone(),
            kernel_host: "127.0.0.1".to_string(),
            kernel_port: 43118,
        };
        let release = VerifiedRelease {
            digest: format!("sha256:{}", "a".repeat(64)),
            kernel_binary: kernel,
        };
        let prev_purpose = std::env::var_os(MANAGED_KERNEL_PURPOSE_ENV);
        let prev_topology = std::env::var_os(MANAGED_PROVIDER_TOPOLOGY_ENV);
        std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, "path1");
        std::env::set_var(MANAGED_KERNEL_PURPOSE_ENV, "offload_job");

        let write_receipt = |purpose: Option<ManagedKernelPurpose>| {
            BootstrapReceipt {
                schema_version: 3,
                status: BootstrapReceiptStatus::Confirmed,
                environment_id: "managed-env-purpose".to_string(),
                machine_id: "managed-machine-purpose".to_string(),
                kernel_id: "managed-kernel-purpose".to_string(),
                generation: 1,
                relay_public_key: "managed-public-key".to_string(),
                runtime_release_digest: format!("sha256:{}", "a".repeat(64)),
                managed_repository_root: Some("/home/chariox".to_string()),
                confirmed_at: Some("2026-09-20T20:00:00Z".to_string()),
                context_plan: None,
                purpose,
            }
            .persist(&config.receipt_path)
            .unwrap();
        };

        // 1. UserMachine receipt must scrub any inherited CHARIOX_MANAGED_KERNEL_PURPOSE.
        write_receipt(None);
        let mut child = spawn_kernel(&config, &release, ManagedProviderTopology::Path1).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(
            std::fs::read_to_string(&output).unwrap().trim(),
            "purpose=<unset>",
            "user_machine must scrub inherited offload purpose env"
        );

        // 2. OffloadJob receipt must pass CHARIOX_MANAGED_KERNEL_PURPOSE=offload_job.
        std::env::remove_var(MANAGED_KERNEL_PURPOSE_ENV);
        write_receipt(Some(ManagedKernelPurpose::OffloadJob));
        let mut child = spawn_kernel(&config, &release, ManagedProviderTopology::Path1).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(
            std::fs::read_to_string(&output).unwrap().trim(),
            "purpose=offload_job",
            "offload_job receipt must propagate offload_job purpose env"
        );

        match prev_purpose {
            Some(v) => std::env::set_var(MANAGED_KERNEL_PURPOSE_ENV, v),
            None => std::env::remove_var(MANAGED_KERNEL_PURPOSE_ENV),
        }
        match prev_topology {
            Some(v) => std::env::set_var(MANAGED_PROVIDER_TOPOLOGY_ENV, v),
            None => std::env::remove_var(MANAGED_PROVIDER_TOPOLOGY_ENV),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_bootstrap_places_kernel_outside_supervisor_cgroup_with_swap_disabled() {
        const TEST_NAME: &str = "managed_bootstrap::supervisor::reload_tests::managed_bootstrap_places_kernel_outside_supervisor_cgroup_with_swap_disabled";
        const ROLE_ENV: &str = "CHARIOX_TEST_ROW209_ROLE";
        const UNIT_ENV: &str = "CHARIOX_TEST_ROW209_UNIT";

        fn remove_cgroup_tree(path: &std::path::Path) {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let child = entry.path();
                    if child.is_dir() {
                        remove_cgroup_tree(&child);
                    }
                }
            }
            let _ = std::fs::remove_dir(path);
        }

        fn own_cgroup_path() -> String {
            std::fs::read_to_string("/proc/self/cgroup")
                .unwrap()
                .lines()
                .find_map(|line| line.strip_prefix("0::").map(|rest| rest.trim().to_string()))
                .expect("cgroup v2 entry in /proc/self/cgroup")
        }

        match std::env::var(ROLE_ENV).ok().as_deref() {
            Some("kernel") => {
                crate::runtime::containment::establish().unwrap();
                let runs = crate::runtime::containment::runs().unwrap();
                let run = crate::runtime::process_resources::Run::new("row209-probe").unwrap();
                let subtree = std::fs::read_to_string(runs.join("cgroup.subtree_control"))
                    .unwrap_or_default();
                let swap_max = std::fs::read_to_string(runs.join("memory.swap.max"))
                    .map(|value| value.trim().to_string())
                    .unwrap_or_else(|_| "<missing>".to_string());
                let cpu_weight = std::fs::read_to_string(runs.join("cpu.weight"))
                    .map(|value| value.trim().to_string())
                    .unwrap_or_else(|_| "<missing>".to_string());
                let self_cg = own_cgroup_path();
                drop(run);
                println!();
                println!("SELF_CGROUP={self_cg}");
                println!("RUNS_PATH={}", runs.display());
                println!("SUBTREE_CONTROL={}", subtree.trim());
                println!("SWAP_MAX={swap_max}");
                println!("CPU_WEIGHT={cpu_weight}");
                return;
            }
            Some("bootstrap") => {
                let unit = std::path::PathBuf::from(std::env::var(UNIT_ENV).unwrap());
                let before_cg = own_cgroup_path();
                assert!(
                    before_cg.ends_with("/supervisor"),
                    "bootstrap test role must start in supervisor/, got {before_cg}"
                );
                clear_test_broker_lease();
                println!();
                for launch in 0..2 {
                    let mut command = Command::new(std::env::current_exe().unwrap());
                    command
                        .args(["--exact", TEST_NAME, "--nocapture"])
                        .env(ROLE_ENV, "kernel")
                        .env(UNIT_ENV, &unit)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    let (child, _, _cgroup) =
                        spawn_with_broker_lease(&mut command, ManagedProviderTopology::Path1)
                            .expect("bootstrap must spawn kernel role");
                    let output = child.wait_with_output().unwrap();
                    drop(_cgroup);
                    assert!(
                        output.status.success(),
                        "kernel launch {launch} failed: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    for line in stdout.lines() {
                        if line.starts_with("SELF_CGROUP=")
                            || line.starts_with("RUNS_PATH=")
                            || line.starts_with("SUBTREE_CONTROL=")
                            || line.starts_with("SWAP_MAX=")
                            || line.starts_with("CPU_WEIGHT=")
                        {
                            println!("LAUNCH{launch}:{line}");
                        }
                    }
                }
                let after_cg = own_cgroup_path();
                assert_eq!(
                    after_cg, before_cg,
                    "bootstrap must remain in its supervisor cgroup"
                );
                let leftover_kernel_dirs: Vec<_> = std::fs::read_dir(&unit)
                    .unwrap()
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name.starts_with("kernel-"))
                    })
                    .map(|entry| entry.path())
                    .collect();
                assert!(
                    leftover_kernel_dirs.is_empty(),
                    "exited kernel launch cgroups must be cleaned up, found: {leftover_kernel_dirs:?}"
                );
                return;
            }
            _ => {}
        }

        fn delegated_memory_parent(root: &std::path::Path) -> Option<std::path::PathBuf> {
            let has_memory = |dir: &std::path::Path| {
                std::fs::read_to_string(dir.join("cgroup.subtree_control")).is_ok_and(|s| {
                    s.split_whitespace()
                        .any(|controller| controller == "memory")
                })
            };
            let can_create_in = |dir: &std::path::Path| {
                let probe = dir.join(format!("row209-probe-{:016x}", rand::random::<u64>()));
                match std::fs::create_dir(&probe) {
                    Ok(()) => {
                        let _ = std::fs::remove_dir(&probe);
                        true
                    }
                    Err(_) => false,
                }
            };
            if has_memory(root) && can_create_in(root) {
                return Some(root.to_path_buf());
            }
            // Only climb to the unit root when `root.parent()` is a delegated subgroup
            // (`kernel` under `scripts/ci/delegated.sh` or `supervisor`), never into a
            // non-delegated parent slice such as `/sys/fs/cgroup/system.slice`.
            let subgroup = root.parent()?;
            let subgroup_name = subgroup.file_name().and_then(|name| name.to_str())?;
            if !matches!(subgroup_name, "kernel" | "supervisor") {
                return None;
            }
            let unit = subgroup.parent()?;
            let controllers = std::fs::read_to_string(unit.join("cgroup.controllers")).ok()?;
            if !controllers
                .split_whitespace()
                .any(|controller| controller == "memory")
            {
                return None;
            }
            for name in ["cpu", "memory", "pids"] {
                if controllers
                    .split_whitespace()
                    .any(|controller| controller == name)
                {
                    let _ = std::fs::write(unit.join("cgroup.subtree_control"), format!("+{name}"));
                }
            }
            (has_memory(unit) && can_create_in(unit)).then(|| unit.to_path_buf())
        }

        crate::runtime::containment::establish().unwrap();
        let root = crate::runtime::containment::root().unwrap();
        let Some(parent) = delegated_memory_parent(root) else {
            eprintln!(
                "SKIP row 209 test: {} lacks memory controller delegation",
                root.display()
            );
            return;
        };

        let unit = parent.join(format!("row209-{:016x}", rand::random::<u64>()));
        let supervisor = unit.join("supervisor");
        std::fs::create_dir(&unit).unwrap();
        std::fs::create_dir(&supervisor).unwrap();

        let output = {
            use std::os::unix::process::CommandExt as _;
            let procs = std::fs::OpenOptions::new()
                .write(true)
                .open(supervisor.join("cgroup.procs"))
                .unwrap();
            let fd = procs.as_raw_fd();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", TEST_NAME, "--nocapture"])
                .env(ROLE_ENV, "bootstrap")
                .env(UNIT_ENV, &unit)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // SAFETY: one async-signal-safe write to a descriptor held open across spawn.
            unsafe {
                command.pre_exec(move || {
                    if libc::write(fd, b"0".as_ptr().cast(), 1) == 1 {
                        Ok(())
                    } else {
                        Err(io::Error::last_os_error())
                    }
                });
            }
            command.output().unwrap()
        };

        // Wait briefly for any exiting kernel cgroup directory to drain, then clean up.
        let deadline = Instant::now() + Duration::from_secs(2);
        while unit.exists() && Instant::now() < deadline {
            remove_cgroup_tree(&unit);
            if unit.exists() {
                thread::sleep(Duration::from_millis(20));
            }
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "bootstrap child failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );

        let unit_rel = unit
            .strip_prefix("/sys/fs/cgroup")
            .unwrap()
            .to_string_lossy()
            .to_string();
        for launch in 0..2 {
            let prefix = format!("LAUNCH{launch}:");
            let field = |name: &str| {
                stdout
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix(&prefix)
                            .and_then(|rest| rest.strip_prefix(&format!("{name}=")))
                    })
                    .unwrap_or_else(|| {
                        panic!("missing {prefix}{name} in output:\n{stdout}\nstderr:\n{stderr}")
                    })
            };
            let self_cg = field("SELF_CGROUP");
            let subtree = field("SUBTREE_CONTROL");
            let swap_max = field("SWAP_MAX");
            let cpu_weight = field("CPU_WEIGHT");
            assert!(
                self_cg.starts_with(&format!("/{unit_rel}/kernel-"))
                    && !self_cg.contains("/supervisor/"),
                "launch {launch}: kernel must run in sibling cgroup under /{unit_rel}/kernel-*, not under supervisor/; got {self_cg}"
            );
            assert!(
                subtree.split_whitespace().any(|c| c == "memory"),
                "launch {launch}: runs cgroup must delegate memory (not fall back to per-process mode); got subtree_control={subtree:?}"
            );
            assert_eq!(
                swap_max, "0",
                "launch {launch}: runs cgroup must set memory.swap.max=0"
            );
            assert_eq!(
                cpu_weight, "10",
                "launch {launch}: runs cgroup must apply workload cpu.weight=10"
            );
        }
    }
}
