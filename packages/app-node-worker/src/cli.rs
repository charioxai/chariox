//! CLI entrypoint for `chariox-app-node-worker`:
//! - `identity [--node <path>]`
//! - `serve-supervised` (FD3 SDK, FD4 CXAWR001/CXAWGO01, FD5 NodeLaunch, FD6 exe pin)
//! - `serve <config.json>` (standalone FD3/FD4 launch for drills/tests)
use crate::{containment, harness::HarnessFile, limits::Limits, supervisor};
use chariox_app_runtime::worker_process::node_config::{NodeLaunch, NodeRuntimeIdentity};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

fn read_fd(number: i32, maximum: usize) -> io::Result<Vec<u8>> {
    let copy = unsafe { libc::fcntl(number, libc::F_DUPFD_CLOEXEC, 8) };
    if copy < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("supervisor descriptor {number} is missing"),
        ));
    }
    unsafe {
        libc::close(number);
    }
    let file = unsafe { File::from_raw_fd(copy) };
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > maximum {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "supervisor input exceeds limit",
        ));
    }
    Ok(bytes)
}

fn inherited_stream(descriptor: i32) -> io::Result<UnixStream> {
    let duplicate = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 5) };
    if duplicate < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "worker requires inherited supervisor descriptor {descriptor}: {}",
                io::Error::last_os_error()
            ),
        ));
    }
    let stream = unsafe { UnixStream::from_raw_fd(duplicate) };
    unsafe {
        libc::close(descriptor);
    }
    Ok(stream)
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

fn resolve_node_candidates(explicit: Option<&str>) -> io::Result<Vec<PathBuf>> {
    if let Some(p) = explicit {
        return Ok(vec![std::fs::canonicalize(p)?]);
    }
    if let Some(env_bin) = std::env::var_os("CHARIOX_NODE_BIN").filter(|v| !v.is_empty()) {
        return Ok(vec![std::fs::canonicalize(env_bin)?]);
    }
    let mut candidates = Vec::new();
    let mut push = |path: &Path| {
        if path.is_file() {
            if let Ok(canonical) = std::fs::canonicalize(path) {
                if !candidates.contains(&canonical) {
                    candidates.push(canonical);
                }
            }
        }
    };
    let exe = std::env::current_exe()?;
    if let Some(sibling) = exe.parent().map(|d| d.join("node")) {
        push(&sibling);
    }
    for candidate in [
        "/usr/local/bin/node",
        "/opt/homebrew/bin/node",
        "/usr/bin/node",
    ] {
        push(Path::new(candidate));
    }
    if candidates.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "pinned node binary not found; pass --node or set CHARIOX_NODE_BIN",
        ));
    }
    Ok(candidates)
}

fn create_cloexec_pipe() -> io::Result<(File, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let read = unsafe { File::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    for fd in [read.as_raw_fd(), write.as_raw_fd()] {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((read, write))
}

fn is_deterministic_exec_incompatibility(err: &io::Error) -> bool {
    match err.raw_os_error() {
        Some(
            libc::EACCES
            | libc::EPERM
            | libc::ENOEXEC
            | libc::ENOENT
            | libc::ENOTDIR
            | libc::EISDIR
            | libc::ELOOP
            | libc::ENAMETOOLONG,
        ) => true,
        #[cfg(target_os = "linux")]
        Some(libc::ELIBBAD) => true,
        _ => false,
    }
}

fn classify_probe_spawn_error(err: io::Error, sandbox_apply_failed: bool) -> io::Error {
    if sandbox_apply_failed {
        return io::Error::other(format!("APP_SANDBOX_APPLY: {err}"));
    }
    if is_deterministic_exec_incompatibility(&err) {
        return io::Error::other(format!("APP_NODE_PROBE_UNUSABLE: {err}"));
    }
    err
}

fn classify_probe_exit_status(status: std::process::ExitStatus) -> io::Error {
    if status.code().is_some() {
        io::Error::other("APP_NODE_PROBE_UNUSABLE: node --version failed inside containment")
    } else {
        io::Error::other(format!(
            "node --version terminated by signal {:?}",
            status.signal()
        ))
    }
}

/// Probe `node --version` inside the worker's own OS containment so wrapper scripts
/// and shims that cannot execute inside the App sandbox are rejected here rather than
/// failing silently at App startup.
fn probe_contained_node_version(node_path: &Path) -> io::Result<String> {
    let prepared = containment::PreparedContainment::prepare_probe(node_path)?;
    let (mut sandbox_read, sandbox_write) = create_cloexec_pipe()?;
    let sandbox_write_fd = sandbox_write.as_raw_fd();
    let mut cmd = Command::new(node_path);
    cmd.arg("--version")
        .env_clear()
        .env("LANG", "C.UTF-8")
        .env("TZ", "UTC")
        .env("OPENSSL_CONF", "/dev/null")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: `apply_in_child` and `libc::write` perform only async-signal-safe
    // syscalls using data pre-allocated before `fork()`.
    unsafe {
        cmd.pre_exec(move || {
            if let Err(err) = prepared.apply_in_child() {
                let marker = b'S';
                let _ = libc::write(
                    sandbox_write_fd,
                    (&marker as *const u8).cast::<libc::c_void>(),
                    1,
                );
                return Err(err);
            }
            Ok(())
        });
    }
    let spawn_result = cmd.spawn();
    drop(sandbox_write);
    let mut marker = [0u8; 1];
    let sandbox_apply_failed = sandbox_read.read(&mut marker).unwrap_or(0) > 0;
    match spawn_result {
        Err(err) => Err(classify_probe_spawn_error(err, sandbox_apply_failed)),
        Ok(child) => {
            let out = child.wait_with_output()?;
            if !out.status.success() {
                return Err(classify_probe_exit_status(out.status));
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        }
    }
}

fn print_identity(explicit_node: Option<&str>) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let worker_build = sha256_file(&exe)?;
    let candidates = resolve_node_candidates(explicit_node)?;
    let mut last_error = None;
    for node_path in candidates {
        match probe_contained_node_version(&node_path) {
            Ok(node_version) => {
                if explicit_node.is_none()
                    && !chariox_app_runtime::worker_process::node::NodeRuntime::is_supported_node_version(&node_version)
                {
                    last_error = Some(io::Error::other(format!(
                        "APP_NODE_PROBE_UNUSABLE: unsupported Node.js version {node_version}"
                    )));
                    continue;
                }
                let node_sha256 = sha256_file(&node_path)?;
                let identity = NodeRuntimeIdentity {
                    worker_build,
                    node_version,
                    node_sha256,
                };
                println!(
                    "{}",
                    serde_json::to_string(&identity)
                        .map_err(|e| io::Error::other(e.to_string()))?
                );
                return Ok(());
            }
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "pinned node binary not found; pass --node or set CHARIOX_NODE_BIN",
        )
    }))
}

fn send_uncontained_refusal() {
    if let Ok(mut stream) = inherited_stream(4) {
        let _ = stream.write_all(b"CXAWC001");
    }
}

fn ready_handshake(
    generation_text: &str,
    installation_id: &str,
    release_digest: &str,
) -> io::Result<()> {
    let generation = generation_text
        .parse::<u64>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid generation"))?;
    if generation == 0
        || generation > i64::MAX as u64
        || generation.to_string() != generation_text
        || installation_id.is_empty()
        || installation_id.len() > 128
        || !installation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        || release_digest.len() != 71
        || !release_digest.starts_with("sha256:")
        || !release_digest[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid worker identity fields",
        ));
    }
    let mut stream = inherited_stream(4)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    stream.write_all(b"CXAWR001")?;
    for value in [generation_text, installation_id, &release_digest[7..]] {
        stream.write_all(&(value.len() as u32).to_be_bytes())?;
        stream.write_all(value.as_bytes())?;
    }
    let mut continuation = [0u8; 8];
    stream.read_exact(&mut continuation)?;
    if &continuation != b"CXAWGO01" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "worker continuation refused",
        ));
    }
    Ok(())
}

fn validate_launch(launch: &NodeLaunch) -> io::Result<()> {
    launch
        .manifest
        .validate(&chariox_app_package::Limits::default())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let entry_rel = launch.manifest.runtime.node_entry().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "manifest must use node engine")
    })?;
    let entry_path = Path::new(&launch.release_root).join(entry_rel);
    let actual_digest = sha256_file(&entry_path)?;
    if actual_digest != launch.entry_digest {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "verified Node entry digest mismatch",
        ));
    }
    for step in &launch.migrations {
        let step_path = Path::new(&launch.release_root).join(&step.entry);
        if sha256_file(&step_path)? != step.digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "verified Node migration digest mismatch",
            ));
        }
    }
    Ok(())
}

fn serve_launch(launch: NodeLaunch) -> io::Result<()> {
    validate_launch(&launch)?;
    let limits = Limits::with_memory_bytes(launch.memory_limit_bytes);
    limits.validate()?;

    // Probe OS containment before advertising CXAWR001 readiness.
    let probe_harness = HarnessFile::materialize()?;
    let probe_paths = supervisor::build_containment_paths(&launch, &probe_harness)?;
    if let Err(err) = containment::verify_available(&probe_paths) {
        send_uncontained_refusal();
        return Err(io::Error::other(format!("APP_SANDBOX_UNAVAILABLE: {err}")));
    }
    drop(probe_harness);

    ready_handshake(
        &launch.generation,
        &launch.installation_id,
        &launch.release_digest,
    )?;

    let stream = inherited_stream(3)?;
    stream.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let tokio_stream = tokio::net::UnixStream::from_std(stream)?;
        supervisor::serve(launch, limits, tokio_stream).await
    })
}

fn serve_supervised() -> io::Result<()> {
    // FD6 pins the verified executable through exec on Linux.
    unsafe {
        libc::close(6);
    }
    let config_bytes = read_fd(5, 256 * 1024)?;
    let launch: NodeLaunch = serde_json::from_slice(&config_bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    serve_launch(launch)
}

fn serve_file(path: &str) -> io::Result<()> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(256 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 256 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "config exceeds 256 KiB",
        ));
    }
    let launch: NodeLaunch = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    serve_launch(launch)
}

pub fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("App Node worker: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["identity"] => print_identity(None),
        ["identity", "--node", node] => print_identity(Some(node)),
        ["serve-supervised"] => serve_supervised(),
        ["serve", config] => serve_file(config),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: chariox-app-node-worker identity [--node PATH] | serve-supervised | serve CONFIG",
        )),
    }
}

#[cfg(test)]
mod probe_classification_tests {
    use super::{classify_probe_exit_status, classify_probe_spawn_error};
    use std::{io, process::Command};

    #[test]
    fn transient_spawn_errors_and_signal_exits_omit_unusable_marker() {
        for errno in [libc::EAGAIN, libc::ENOMEM, libc::EMFILE, libc::ENFILE] {
            let err = classify_probe_spawn_error(io::Error::from_raw_os_error(errno), false);
            assert!(
                !err.to_string().contains("APP_NODE_PROBE_UNUSABLE:"),
                "transient errno {errno} must not be marked cacheably unusable: {err}"
            );
        }

        for errno in [libc::EACCES, libc::EPERM, libc::ENOEXEC, libc::ENOENT] {
            let err = classify_probe_spawn_error(io::Error::from_raw_os_error(errno), false);
            assert!(
                err.to_string().contains("APP_NODE_PROBE_UNUSABLE:"),
                "deterministic errno {errno} must carry APP_NODE_PROBE_UNUSABLE: {err}"
            );
        }

        let sandbox_err =
            classify_probe_spawn_error(io::Error::from_raw_os_error(libc::EPERM), true);
        assert!(sandbox_err.to_string().contains("APP_SANDBOX_APPLY:"));

        let exit_status = Command::new("/bin/sh")
            .args(["-c", "exit 1"])
            .status()
            .expect("spawn exit 1");
        assert!(
            classify_probe_exit_status(exit_status)
                .to_string()
                .contains("APP_NODE_PROBE_UNUSABLE:"),
            "deterministic non-zero exit must carry APP_NODE_PROBE_UNUSABLE"
        );

        let signal_status = Command::new("/bin/sh")
            .args(["-c", "kill -9 $$"])
            .status()
            .expect("spawn signal exit");
        let signal_err = classify_probe_exit_status(signal_status);
        assert!(
            !signal_err.to_string().contains("APP_NODE_PROBE_UNUSABLE:"),
            "signal exit must not carry APP_NODE_PROBE_UNUSABLE: {signal_err}"
        );
    }
}
