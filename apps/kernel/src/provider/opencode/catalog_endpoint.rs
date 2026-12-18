use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::{ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use super::ports::resolve_opencode_catalog_port;
use crate::error::DaemonError;
use crate::provider::account_endpoints::{AccountEndpoints, ManagedAccountEndpoint};
use crate::provider::startup_diagnostic::ProviderStartupDiagnostic;
use crate::provider::OpenCodeClient;

pub(crate) const OPENCODE_CATALOG_START: &str = "start OpenCode catalog";
// Row 1362: OpenCode's catalog and installed-skills results are cached in memory and on disk
// (6 h TTL), so keep the helper daemon warm strictly above the 30 s cold-bootstrap HTTP read
// timeout in `opencode_client/http.rs` (preventing mid-request kills on slower ARM64 hosts)
// while retiring it well below the old 60 s window once idle.
const OPENCODE_CATALOG_IDLE_TIMEOUT: Duration = Duration::from_secs(35);
const OPENCODE_CATALOG_MAX_RSS_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub(in crate::provider) struct OpenCodeCatalogStartup {
    executable: String,
    port: u16,
}

impl OpenCodeCatalogStartup {
    pub(in crate::provider) fn failure(
        self,
        status: Option<ExitStatus>,
        diagnostic: &ProviderStartupDiagnostic,
    ) -> DaemonError {
        let (bytes, stderr, address_in_use, recognized) = diagnostic.read().map_or_else(
            || (0, String::new(), false, None),
            |output| {
                (
                    output.bytes,
                    output.opencode_stderr_excerpt(),
                    output.addresses_conflict(),
                    output.recognized_summary(),
                )
            },
        );
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        // OpenCode can report a generic ServeError for a failed bind.
        let address_in_use = address_in_use
            || (stderr.lines().any(|line| line == "ServeError")
                && TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_ok());
        crate::logging::warn_with_fields(
            "opencode.catalog",
            "OpenCode catalog helper failed to start",
            serde_json::json!({
                "provider": "opencode",
                "version": self.version(),
                "port": self.port,
                "exit_status": status.map(|status| status.to_string()),
                "diagnostic_class": if address_in_use { "address_in_use" } else if recognized.is_some() { "recognized" } else { "unclassified" },
                "diagnostic_summary": recognized,
                "stderr_bytes": bytes,
                "stderr_excerpt": stderr,
            }),
        );
        let message = if address_in_use {
            format!(
                "Another program is using port {}. Retry to start OpenCode on a free port.",
                self.port
            )
        } else if let Some(summary) = recognized {
            // A recognized boundary failure (for example a denied namespace) keeps the recovery
            // guidance: retrying cannot repair that environment setting.
            format!("OpenCode could not start its model catalog; {summary}")
        } else {
            "OpenCode could not start its model catalog. Retry starting OpenCode.".into()
        };
        DaemonError::LocalTransport {
            operation: OPENCODE_CATALOG_START,
            message,
        }
    }

    fn version(&self) -> Option<String> {
        crate::provider::cached_provider_version_probe(
            "opencode:catalog-version",
            std::path::Path::new(&self.executable),
            || {
                let command = crate::provider::managed_isolated_utility_command(
                    self.executable.clone(),
                    vec!["--version".into()],
                    BTreeMap::new(),
                    None,
                    "opencode:version",
                )
                .map_err(|error| error.to_string())?;
                let output = crate::runtime::bounded_process::capture::capture(
                    command,
                    Duration::from_secs(2),
                )
                .map_err(|error| format!("{error:?}"))?;
                let version = std::str::from_utf8(&output.stdout)
                    .map_err(|_| "invalid utf8".to_string())?
                    .trim();
                (output.status.success()
                    && version.len() <= 32
                    && version.split('.').count() == 3
                    && version.split('.').all(|part| {
                        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                    }))
                .then(|| version.to_string())
                .ok_or_else(|| "invalid opencode version".to_string())
            },
            std::convert::identity,
        )
        .ok()
    }
}

static OPENCODE_ACCOUNT_ENDPOINTS: OnceLock<AccountEndpoints> = OnceLock::new();

pub fn opencode_catalog_endpoint() -> Result<String, DaemonError> {
    let port = resolve_opencode_catalog_port()?;
    Ok(format!("http://127.0.0.1:{port}"))
}

pub(crate) fn ensure_opencode_account_endpoint(
    owner_user_id: &str,
    account_profile: &str,
    environment: BTreeMap<String, String>,
) -> Result<String, DaemonError> {
    let key = format!("{owner_user_id}\0{account_profile}");
    let executable_revision = super::peek_opencode_executable()
        .and_then(|path| crate::provider::provider_executable_revision(&path));
    let owner_user_id = owner_user_id.to_string();
    let account_profile = account_profile.to_string();
    OPENCODE_ACCOUNT_ENDPOINTS
        .get_or_init(|| {
            AccountEndpoints::with_limits(
                "opencode.catalog",
                Some(OPENCODE_CATALOG_IDLE_TIMEOUT),
                Some(OPENCODE_CATALOG_MAX_RSS_BYTES),
            )
        })
        .ensure_scoped(
            key.clone(),
            key,
            executable_revision,
            endpoint_is_healthy,
            Duration::from_secs(10),
            move || {
                let request = crate::provider::LaunchProviderRequest::new(
                    "provider-account",
                    "opencode",
                    "opencode",
                    &account_profile,
                    "default",
                )
                .with_owner_user_id(&owner_user_id)
                .with_provider_account_env(environment);
                let launch = super::plan_opencode_launch(Some(&request))?;
                let endpoint = launch.structured_endpoint.clone().ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "ensure_opencode_account_endpoint",
                        message: "OpenCode account launch did not expose an endpoint".to_string(),
                    }
                })?;
                let startup = OpenCodeCatalogStartup {
                    executable: launch
                        .pty_program
                        .clone()
                        .expect("managed OpenCode executable"),
                    port: endpoint
                        .rsplit_once(':')
                        .and_then(|(_, port)| port.parse().ok())
                        .expect("managed OpenCode port"),
                };
                let launch = crate::provider::apply_managed_provider_isolation(launch, &request)?;
                #[cfg(target_os = "linux")]
                let launch = {
                    let mut launch = launch;
                    bind_launch_to_parent_death(&mut launch);
                    launch
                };
                let mut command = crate::provider::command_from_provider_launch(launch)?;
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped());
                for name in crate::account_profile::provider_auth_env_vars("opencode") {
                    command.env_remove(name);
                }
                #[cfg(unix)]
                apply_catalog_child_pre_exec(&mut command);
                let mut endpoint = ManagedAccountEndpoint::spawn(endpoint, command, |error| {
                    DaemonError::LocalTransport {
                        operation: "ensure_opencode_account_endpoint",
                        message: format!(
                            "failed to start profile-specific OpenCode server: {error}"
                        ),
                    }
                })?;
                endpoint.opencode_startup = Some(startup);
                Ok(endpoint)
            },
        )
}

pub(crate) fn invalidate_opencode_account_endpoint(owner_user_id: &str, account_profile: &str) {
    super::catalog_cache::invalidate_opencode_catalog_and_skills_cache(
        owner_user_id,
        account_profile,
    );
    if let Some(endpoints) = OPENCODE_ACCOUNT_ENDPOINTS.get() {
        endpoints.invalidate(format!("{owner_user_id}\0{account_profile}"));
    }
}

pub(crate) fn shutdown_opencode_account_endpoints() {
    if let Some(endpoints) = OPENCODE_ACCOUNT_ENDPOINTS.get() {
        endpoints.shutdown();
    }
}

#[cfg(target_os = "linux")]
fn bind_launch_to_parent_death(launch: &mut crate::provider::ProviderLaunchResult) {
    // The kernel runs with PR_SET_DUMPABLE(0), so Linux clears any pre-exec
    // PR_SET_PDEATHSIG across execve. Binding after exec via bwrap's
    // --die-with-parent (or setpriv --pdeathsig KILL when unconfined) ensures
    // the catalog helper dies immediately if the kernel exits abruptly.
    if launch.pty_args.iter().any(|arg| arg == "--die-with-parent") {
        return;
    }
    let is_bwrap_path = |value: &str| {
        std::path::Path::new(value)
            .file_name()
            .and_then(|name| name.to_str())
            == Some("bwrap")
    };
    if launch.pty_program.as_deref().is_some_and(is_bwrap_path) {
        launch.pty_args.insert(0, "--die-with-parent".to_string());
        return;
    }
    if let Some(index) = launch.pty_args.iter().position(|arg| is_bwrap_path(arg)) {
        launch
            .pty_args
            .insert(index + 1, "--die-with-parent".to_string());
        return;
    }
    if let Some(program) = launch.pty_program.take() {
        let setpriv = find_setpriv_executable();
        if let Some(setpriv) = setpriv {
            let mut wrapped = vec![
                "--pdeathsig".to_string(),
                "KILL".to_string(),
                "--".to_string(),
                program,
            ];
            wrapped.append(&mut launch.pty_args);
            launch.pty_program = Some(setpriv.to_string_lossy().to_string());
            launch.pty_args = wrapped;
        } else {
            launch.pty_program = Some(program);
        }
    }
}

#[cfg(target_os = "linux")]
fn find_setpriv_executable() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .map(|directory| directory.join("setpriv"))
        .find(|candidate| candidate.is_file())
        .or_else(|| {
            ["/usr/bin/setpriv", "/bin/setpriv"]
                .into_iter()
                .map(std::path::PathBuf::from)
                .find(|candidate| candidate.is_file())
        })
}

#[cfg(unix)]
fn apply_catalog_child_pre_exec(command: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    let parent_pid = unsafe { libc::getpid() };
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            {
                // `spawn_command` launches on the permanent kernel spawn-owner
                // thread, so PR_SET_PDEATHSIG ends the catalog helper
                // immediately if the kernel exits abruptly (SIGKILL / OOM)
                // instead of leaving an orphaned `opencode serve` behind.
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent_pid {
                    libc::_exit(1);
                }
            }
            Ok(())
        });
    }
}

fn endpoint_is_healthy(base_url: &str) -> bool {
    OpenCodeClient::new("catalog", base_url)
        .and_then(|client| client.check_health())
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed_start(stderr: &str) -> DaemonError {
        let mut child = crate::process_spawn::command("sh")
            .args(["-c", &format!("printf '%s\\n' '{stderr}' >&2; exit 1")])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let diagnostic = ProviderStartupDiagnostic::capture(&mut child, true);
        let status = child.wait().unwrap();
        OpenCodeCatalogStartup {
            executable: "opencode-test-missing".to_string(),
            port: 1,
        }
        .failure(Some(status), &diagnostic)
    }

    fn message(error: DaemonError) -> String {
        match error {
            DaemonError::LocalTransport { operation, message } => {
                assert_eq!(operation, OPENCODE_CATALOG_START);
                message
            }
            other => panic!("unexpected error {other:?}"),
        }
    }

    #[test]
    fn a_namespace_denial_keeps_its_recovery_guidance() {
        let message = message(failed_start(
            "bwrap: Creating new namespace failed: Operation not permitted: private-fixture-marker",
        ));
        assert!(
            message.contains("slices.linux.allow_provider_sandbox_compatibility"),
            "{message}"
        );
        assert!(message.contains("recreate the slice"), "{message}");
        assert!(message.contains("namespace,permission_denied"), "{message}");
        assert!(!message.contains("private-fixture-marker"), "{message}");
        assert!(!message.contains("Retry starting OpenCode"), "{message}");
    }

    #[test]
    fn catalog_failures_keep_a_port_conflict_message_and_hide_other_provider_text() {
        {
            // A port conflict keeps its specialised message.
            let conflict = message(failed_start("Address already in use"));
            assert_eq!(
                conflict,
                "Another program is using port 1. Retry to start OpenCode on a free port."
            );
        }
        {
            // An unrecognised failure says retry and shows no provider text.
            let unrecognised = message(failed_start("client_secret=private-fixture-marker"));
            assert_eq!(
                unrecognised,
                "OpenCode could not start its model catalog. Retry starting OpenCode."
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn catalog_child_dies_immediately_when_parent_is_killed_abruptly() {
        use std::io::BufRead;
        let helper = format!(
            "{}::catalog_pdeathsig_parent_helper",
            module_path!().split_once("::").unwrap().1
        );
        let mut parent = crate::process_spawn::command(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                &helper,
                "--test-threads=1",
                "--nocapture",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = std::io::BufReader::new(parent.stdout.take().unwrap());
        let mut child_pid = None;
        let mut line = String::new();
        let mut seen_output = String::new();
        while reader.read_line(&mut line).unwrap() > 0 {
            seen_output.push_str(&line);
            if let Some((_, rest)) = line.trim().split_once("CATALOG_CHILD_PID=") {
                child_pid = rest.trim().parse::<u32>().ok();
                break;
            }
            line.clear();
        }
        let child_pid = child_pid.unwrap_or_else(|| {
            panic!("helper must report spawned catalog child pid; stdout={seen_output:?}")
        });
        let mut cleanup =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_pid(child_pid).unwrap();
        assert!(
            !cleanup.all_exited().unwrap(),
            "catalog child should be alive while parent is alive"
        );
        // Abruptly terminate the parent (simulating SIGKILL / OOM) without running shutdown hooks.
        let _ = parent.kill();
        let _ = parent.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !cleanup.all_exited().unwrap() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let survived = !cleanup.all_exited().unwrap();
        let _ = cleanup.kill_owned_processes();
        assert!(
            !survived,
            "catalog child {child_pid} survived abrupt parent exit instead of dying via PR_SET_PDEATHSIG"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "subprocess-only: spawns a pdeathsig child and blocks until killed"]
    fn catalog_pdeathsig_parent_helper() {
        // Match the production kernel's non-dumpable state, where Linux clears
        // pre-exec PR_SET_PDEATHSIG across execve.
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) }, 0);
        let mut launch = crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "opencode:catalog-test".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sleep".to_string()),
            pty_args: vec!["30".to_string()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        bind_launch_to_parent_death(&mut launch);
        let mut command = crate::provider::command_from_provider_launch(launch).unwrap();
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        apply_catalog_child_pre_exec(&mut command);
        let run = crate::runtime::process_resources::Run::new("catalog-test").unwrap();
        let mut child = crate::process_spawn::spawn_command(command, &run).unwrap();
        use std::io::Write as _;
        println!("\nCATALOG_CHILD_PID={}", child.id());
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_secs(30));
        let _ = child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bind_launch_to_parent_death_inserts_die_with_parent_for_bwrap() {
        let mut launch = crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "opencode:catalog".to_string(),
            pty_target: None,
            pty_program: Some("/usr/bin/env".to_string()),
            pty_args: vec![
                "--ignore-signal=HUP,INT,QUIT,TERM".to_string(),
                "--".to_string(),
                "/usr/bin/bwrap".to_string(),
                "--dev-bind".to_string(),
                "/".to_string(),
                "/".to_string(),
            ],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        bind_launch_to_parent_death(&mut launch);
        assert_eq!(launch.pty_args[2], "/usr/bin/bwrap");
        assert_eq!(launch.pty_args[3], "--die-with-parent");
        assert_eq!(launch.pty_args[4], "--dev-bind");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bind_launch_to_parent_death_resolves_setpriv_from_path() {
        let _env = crate::env_lock::lock();
        let previous_path = std::env::var_os("PATH");
        let root = crate::test_support::TestWorktree::new("opencode-setpriv-path");
        let fake_setpriv = root.path().join("setpriv");
        std::fs::write(&fake_setpriv, "#!/bin/sh\nexit 0\n").unwrap();
        std::env::set_var("PATH", root.path());

        let mut launch = crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "opencode:catalog".to_string(),
            pty_target: None,
            pty_program: Some("/usr/local/bin/opencode".to_string()),
            pty_args: vec!["serve".to_string()],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        bind_launch_to_parent_death(&mut launch);

        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }

        assert_eq!(
            launch.pty_program.as_deref(),
            Some(fake_setpriv.to_string_lossy().as_ref())
        );
        assert_eq!(
            launch.pty_args,
            vec![
                "--pdeathsig",
                "KILL",
                "--",
                "/usr/local/bin/opencode",
                "serve"
            ]
        );
    }
}
