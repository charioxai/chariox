use crate::account_profile::{
    ProviderAccountAuthState, ProviderAccountProfile, ProviderAccountProfileRegistry,
    ProviderAccountUsageSnapshot,
};
use crate::{DaemonApp, DaemonConfig, DaemonError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

mod account_models;
pub(crate) mod allocation;
pub(crate) use account_models::{seed_account_models, seed_default_account_models};
#[cfg(unix)]
mod claude_executable;
#[cfg(unix)]
mod codex_executable;
#[cfg(unix)]
mod detached_job;
mod environment;
mod home_program;
pub(crate) mod localhost_tls;
#[cfg(unix)]
pub(crate) use claude_executable::TestClaudeExecutable;
#[cfg(unix)]
pub(crate) use codex_executable::TestCodexExecutable;
#[cfg(unix)]
pub(crate) use detached_job::{detached_job, detached_sleeper_running, process_alive, session_job};
pub(crate) use home_program::HomeProgram;
#[cfg(unix)]
pub(crate) mod opencode_2;
#[cfg(unix)]
mod pre_exec_child;
mod provider_retirement;
mod room_turn;
mod runtime_mcp;
pub(crate) mod secret_scan;
mod skill_catalog;
pub(crate) mod task_delta;
mod task_subscription;
#[cfg(target_os = "linux")]
mod thread_stack;
pub(crate) mod working_agent_ages;
pub(crate) use crate::test_temp_dir::{TestTempDir, TestTempFile, TestTempPath};
#[cfg(unix)]
pub(crate) use environment::{
    child_skip_lines, environment_test_isolated, isolate_environment_test,
    leave_environment_isolation,
};
#[cfg(unix)]
pub(crate) use pre_exec_child::PreExecChild;
pub(crate) use provider_retirement::{
    finish_provider_retirements, finish_provider_retirements_shared, retry_while_retiring,
};
pub(crate) use room_turn::admit_room_test_turn;
pub(crate) use runtime_mcp::TestRuntimeMcp;
pub(crate) use skill_catalog::install_skill_through_requests;
pub(crate) use task_subscription::mixed_task_subscription_updates;
#[cfg(target_os = "linux")]
pub(crate) use thread_stack::{
    current_thread_stack_size, rerun_without_min_stack, spawned_thread_stack_size,
};

/// Run ambient-environment fixtures outside the parallel test process. A mutex
/// around writers cannot protect unlocked readers or children inheriting env.
/// Place this first in any test that mutates env or calls an env-mutating fixture.
macro_rules! isolated_env_test {
    () => {
        $crate::test_support::isolated_env_test!(std::time::Duration::from_secs(180));
    };
    ($timeout:expr) => {
        if $crate::test_support::isolate_environment_test($timeout) {
            return;
        }
    };
}
pub(crate) use isolated_env_test;

/// A private libtest executable cannot re-exec after a root probe drops to UID 65534.
#[cfg(target_os = "linux")]
pub(crate) fn test_binary_allows_other_execute() -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata("/proc/self/exe")
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o001 != 0 {
        return true;
    }
    report_skipped(&format!(
        "UID 65534 needs execute permission on the test binary (mode {mode:04o}); build with umask 0022"
    ));
    false
}

#[cfg(target_os = "linux")]
pub(crate) fn bubblewrap_namespaces_unavailable(stderr: &str) -> bool {
    (stderr.contains("No permissions to create") && stderr.contains("namespace"))
        || (stderr.contains("namespace")
            && (stderr.contains("Operation not permitted") || stderr.contains("Permission denied")))
}

/// Bubblewrap starts with the mount namespace the ordinary state confinement needs.
pub(crate) fn has_user_namespaces() -> bool {
    bubblewrap_probe_passes("bwrap", MOUNT_NAMESPACE_ARGS)
}

/// Managed isolation and the workflow-code compiler start Bubblewrap with
/// `--unshare-user`, which a root runner may refuse while it still allows mounts.
pub(crate) fn has_unshared_user_namespace() -> bool {
    bubblewrap_probe_passes("bwrap", USER_NAMESPACE_ARGS)
}

const MOUNT_NAMESPACE_ARGS: &[&str] = &[];
const USER_NAMESPACE_ARGS: &[&str] = &["--unshare-user"];

fn bubblewrap_probe_passes(program: &str, namespace_args: &[&str]) -> bool {
    #[cfg(target_os = "linux")]
    {
        use crate::runtime::bounded_process::BoundedCommandExt as _;
        let output = std::process::Command::new(program)
            .args(namespace_args)
            .args(["--dev-bind", "/", "/", "--", "/bin/true"])
            .bounded_output();
        let output = match output {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                report_skipped("needs Bubblewrap; install bwrap and run in a systemd unit");
                return false;
            }
            Err(error) => panic!("could not run Bubblewrap namespace probe: {error}"),
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if bubblewrap_namespaces_unavailable(&stderr) {
                report_skipped("needs user namespaces; run in a systemd unit");
                return false;
            }
            panic!(
                "Bubblewrap namespace probe failed ({}): {stderr}",
                output.status
            );
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (program, namespace_args);
    true
}

#[cfg(target_os = "linux")]
fn report_skipped(reason: &str) {
    if environment_test_isolated() {
        // The parent adds the name when it forwards the child’s skip message.
        eprintln!("SKIP {reason}");
    } else {
        eprintln!(
            "SKIP {}: {reason}",
            std::thread::current().name().unwrap_or("test")
        );
    }
}

static TEST_WORKTREE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Dropped router tasks may briefly retain the durable store's ownership fence.
/// Yield until they finish, retrying only that explicit busy-owner error.
pub(crate) async fn bootstrap_after_test_owner_exit(config: DaemonConfig) -> DaemonApp {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match DaemonApp::bootstrap(config.clone()) {
                Ok(app) => return app,
                Err(DaemonError::LocalTransport {
                    operation: "durable_state.acquire_owner",
                    message,
                }) if message == "durable state is already owned by another kernel" => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(error) => panic!("restart should bootstrap: {error}"),
            }
        }
    })
    .await
    .expect("the dropped kernel's background owners should exit")
}

/// Unix socket paths must fit sun_path even when the executor sets a long TMPDIR.
#[cfg(unix)]
pub(crate) struct TestSocketDirectory(PathBuf);

#[cfg(unix)]
impl TestSocketDirectory {
    pub(crate) fn new() -> Self {
        let path = PathBuf::from("/tmp").join(format!("cx-sock-{:032x}", rand::random::<u128>()));
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .expect("create private test socket directory");
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(unix)]
impl Drop for TestSocketDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A real, disposable working directory for provider-launch fixtures.
///
/// Provider launch preflight intentionally rejects synthetic paths. Keep the
/// fixture's lifetime tied to the test so callers cannot accidentally leave
/// shared worktree state behind.
pub(crate) struct TestWorktree {
    path: PathBuf,
    // Dropped after the directory goes: it ends with the worktree.
    runtime_mcp: Option<TestRuntimeMcp>,
}

pub(crate) fn test_workspace_root() -> PathBuf {
    let root = std::env::var_os("CHARIOX_TEST_WORKTREE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(session_workspace_temp_dir);
    assert!(root.is_absolute(), "test workspace parent must be absolute");
    root
}

/// A test started as a Chariox job gets a TMPDIR inside the lane's `~/.chariox` state. A session
/// workspace there is refused at launch ("inside protected Chariox service state"), so every
/// fixture that runs a command would end with no exit status. Those tests take a workspace
/// parent that is not service state, which `CHARIOX_TEST_WORKTREE_ROOT` still overrides.
fn session_workspace_temp_dir() -> PathBuf {
    let temp = std::env::temp_dir();
    match crate::git_worktree_placement::preflight_working_directory(
        &temp,
        "test workspace",
        false,
        &[],
    ) {
        Ok(_) => temp,
        Err(_) => PathBuf::from("/var/tmp"),
    }
}

impl TestWorktree {
    pub(crate) fn new(label: &str) -> Self {
        let nonce = crate::session::unix_epoch_ms();
        let sequence = TEST_WORKTREE_COUNTER.fetch_add(1, Ordering::Relaxed);
        // MP-08 / MP-11: scratch can live in protected service state, while
        // real session workspaces must stay outside that state. Builder lanes
        // provide their own disposable workspace parent without moving TMPDIR.
        let root = test_workspace_root();
        let path = root.join(format!(
            "chariox-test-worktree-{label}-{}-{nonce}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("test worktree should exist");
        // Disk-backed test TMPDIRs may use an alias outside protected service
        // state. Provider discovery binds to its canonical working directory.
        let path = path.canonicalize().expect("test worktree should resolve");
        Self {
            path,
            runtime_mcp: None,
        }
    }

    /// Serves the kernel's runtime MCP endpoint on an ephemeral port until the
    /// worktree ends, and points `config` at it. A real OpenCode launch waits
    /// until its `chariox` MCP server reports connected; without a listener on
    /// the configured port, those tests only pass when another test happens to
    /// serve the fixed default port.
    pub(crate) fn serve_runtime_mcp(&mut self, config: &mut DaemonConfig) {
        self.runtime_mcp = Some(TestRuntimeMcp::serve(config));
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn session_request(&self) -> crate::session::CreateSessionRequest {
        let path = self.path.display().to_string();
        crate::session::CreateSessionRequest::new(path.clone(), path)
    }
}

impl Drop for TestWorktree {
    fn drop(&mut self) {
        crate::test_temp_dir::remove_or_keep(&self.path);
    }
}

/// Synthetic runtime fixtures must not discover the developer's real provider credentials.
/// A fresh unavailable usage observation keeps optional native usage probes out of the fixture.
pub(crate) fn authenticate_provider_account(
    registry: &ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
) -> Result<ProviderAccountProfile, DaemonError> {
    let mut usage = ProviderAccountUsageSnapshot::unavailable(profile_id, provider);
    usage.observed_at_ms = Some(crate::session::unix_epoch_ms());
    usage.source = "test.fixture".to_string();
    registry.update_observation(
        owner_user_id,
        provider,
        profile_id,
        ProviderAccountAuthState::Authenticated,
        None,
        None,
        None,
        Some(usage),
    )
}

/// An authenticated account whose provider reports every allowance used up until `resets_at_ms`.
pub(crate) fn exhaust_provider_account(
    registry: &ProviderAccountProfileRegistry,
    owner_user_id: &str,
    provider: &str,
    profile_id: &str,
    resets_at_ms: u64,
) -> Result<ProviderAccountProfile, DaemonError> {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
    };
    authenticate_provider_account(registry, owner_user_id, provider, profile_id)?;
    let now_ms = crate::session::unix_epoch_ms();
    let weekly = ProviderAccountUsageMeter {
        meter_id: "rolling/10080".to_string(),
        label: "Weekly".to_string(),
        service_id: None,
        kind: ProviderAccountUsageMeterKind::RollingLimit,
        scope: ProviderAccountUsageMeterScope::Account,
        used_percent: Some(100.0),
        used: None,
        remaining: None,
        total: None,
        unit: None,
        window_duration_minutes: Some(10080),
        resets_at_ms: Some(resets_at_ms),
        state: ProviderAccountUsageMeterState::Exhausted,
        source: "test.fixture".to_string(),
        observed_at_ms: now_ms,
    };
    // Codex draws credits once its allowance is gone, so it is blocked only
    // when its credits are used up too.
    let credits = ProviderAccountUsageMeter {
        meter_id: "credits".to_string(),
        label: "Credits".to_string(),
        kind: ProviderAccountUsageMeterKind::CreditBalance,
        used_percent: None,
        window_duration_minutes: None,
        resets_at_ms: None,
        ..weekly.clone()
    };
    let meters = if provider == "codex" {
        vec![weekly, credits]
    } else {
        vec![weekly]
    };
    registry.update_usage(
        owner_user_id,
        provider,
        profile_id,
        ProviderAccountUsageSnapshot {
            profile_id: profile_id.to_string(),
            provider: provider.to_string(),
            availability: ProviderAccountUsageAvailability::Available,
            meters,
            observed_at_ms: Some(now_ms),
            source: "test.fixture".to_string(),
            management_url: None,
        },
    )
}

pub(crate) fn bootstrap_authenticated_app(config: DaemonConfig) -> Result<DaemonApp, DaemonError> {
    let app = DaemonApp::bootstrap(config)?;
    let registry = app.provider_account_profile_registry();
    for profile in registry.list_all()? {
        authenticate_provider_account(
            &registry,
            &profile.owner_user_id,
            &profile.provider,
            &profile.profile_id,
        )?;
    }
    Ok(app)
}

#[test]
fn authenticated_fixture_keeps_new_unavailable_accounts_blocked() {
    let app = bootstrap_authenticated_app(DaemonConfig::for_tests()).expect("fixture should boot");
    let registry = app.provider_account_profile_registry();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    registry
        .require_authenticated(owner, "codex", "default", Some("gpt-test"), "test")
        .expect("default fixture account should be authenticated");
    let unavailable = registry
        .create_managed(owner, "codex", "Unavailable")
        .expect("unavailable account should register");
    assert!(registry
        .require_authenticated(
            owner,
            "codex",
            &unavailable.profile_id,
            Some("gpt-test"),
            "test"
        )
        .is_err());
}

/// MP-11: exercise FIFO rejection without leaving a blocked test thread behind.
#[cfg(unix)]
pub(crate) fn assert_fifo_rejected(reader: impl FnOnce(PathBuf) -> bool + Send + 'static) {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let root = std::env::temp_dir().join(format!("mp11-fifo-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    let fifo = root.join("input");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (send, receive) = std::sync::mpsc::channel();
    let input = fifo.clone();
    let thread = std::thread::spawn(move || {
        send.send(reader(input)).unwrap();
    });
    let outcome = receive.recv_timeout(std::time::Duration::from_secs(1));
    let timely = outcome.is_ok();
    let settled = if outcome.is_ok() {
        outcome
    } else {
        // Release an old blocking open/read without leaving a reader behind.
        use std::io::Write;
        let mut unblock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&fifo)
            .unwrap();
        unblock.write_all(b"synthetic-fifo-fixture").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        drop(unblock);
        receive.recv_timeout(std::time::Duration::from_secs(2))
    };
    let joined = thread.join();
    std::fs::remove_dir_all(root).unwrap();
    joined.unwrap();
    let refused = settled.expect("released FIFO reader should finish");
    assert!(timely, "FIFO open blocked before regular-file validation");
    assert!(refused, "FIFO was admitted as regular input");
}

// MP-08 / MP-10 / MP-11: one generated snapshot version pin for every shape test.
pub(crate) fn expected_local_protocol_version() -> u32 {
    serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../fixtures/protocol-versions.json"
    ))
    .unwrap()["local"]
        .as_u64()
        .unwrap() as u32
}
pub(crate) fn expected_relay_peer_protocol_version() -> u32 {
    serde_json::from_str::<serde_json::Value>(include_str!(
        "../../../fixtures/protocol-versions.json"
    ))
    .unwrap()["relayPeer"]
        .as_u64()
        .unwrap() as u32
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{
        bubblewrap_namespaces_unavailable, bubblewrap_probe_passes, MOUNT_NAMESPACE_ARGS,
        USER_NAMESPACE_ARGS,
    };

    /// A root runner that mounts but may not unshare a user namespace: ordinary state
    /// confinement runs there, managed isolation does not.
    #[test]
    fn the_mount_probe_passes_where_only_the_user_namespace_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_support::TestTempDir::new("bwrap-without-userns");
        let bwrap = dir.path().join("bwrap");
        std::fs::write(
            &bwrap,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = --unshare-user ]; then\n    echo 'bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.' >&2\n    exit 1\n  fi\ndone\n",
        )
        .unwrap();
        std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bwrap = bwrap.to_str().unwrap();
        assert!(bubblewrap_probe_passes(bwrap, MOUNT_NAMESPACE_ARGS));
        assert!(!bubblewrap_probe_passes(bwrap, USER_NAMESPACE_ARGS));
    }

    #[test]
    fn bubblewrap_namespaces_unavailable_recognizes_namespace_refusals_only() {
        for message in [
            "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.",
            "bwrap: No permissions to create a new namespace",
            "bwrap: Creating new namespace failed: Operation not permitted",
            "bwrap: Creating new namespace failed: Permission denied",
        ] {
            assert!(
                bubblewrap_namespaces_unavailable(message),
                "expected namespace refusal match for: {message}"
            );
        }
        for other in [
            "bwrap: Can't bind mount: Permission denied",
            "bwrap: execvp /bin/missing: No such file or directory",
            "Operation not permitted",
        ] {
            assert!(
                !bubblewrap_namespaces_unavailable(other),
                "unexpected namespace refusal match for: {other}"
            );
        }
    }
}
