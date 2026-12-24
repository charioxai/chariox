use std::collections::BTreeMap;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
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
    pub(in crate::provider) fn set_port(&mut self, port: u16) {
        self.port = port;
    }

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
        // OpenCode can report a generic ServeError for a failed bind, including
        // when the port is held by a non-listening outbound client or TIME_WAIT
        // socket (where connect_timeout gets ECONNREFUSED, while bind gets AddrInUse).
        let address_in_use = address_in_use
            || (self.port > 0
                && stderr.lines().any(|line| line == "ServeError")
                && (TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_ok()
                    || matches!(
                        TcpListener::bind(address),
                        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
                    )));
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
        .and_then(|path| crate::provider::provider_executable_revision(&path))
        // Once the person's own plugins are installed, the list is read again with them.
        .map(|revision| {
            let pending = super::settings_folder::install_pending(&environment, None);
            format!("{revision} install_pending={pending}")
        });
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
                let notes = super::settings_folder::hold_settings_folders(
                    &request.provider_account_env,
                    None,
                    super::settings_folder::noted_folders_path(),
                );
                let launch = super::plan_opencode_catalog_launch(&request)?;
                let explicit_endpoint = launch.structured_endpoint.clone();
                let startup = OpenCodeCatalogStartup {
                    executable: launch
                        .pty_program
                        .clone()
                        .expect("managed OpenCode executable"),
                    port: explicit_endpoint
                        .as_deref()
                        .and_then(|endpoint| endpoint.rsplit_once(':'))
                        .and_then(|(_, port)| port.parse().ok())
                        .unwrap_or(0),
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
                    .stdout(if explicit_endpoint.is_some() {
                        Stdio::null()
                    } else {
                        Stdio::piped()
                    })
                    .stderr(Stdio::piped());
                for name in crate::account_profile::provider_auth_env_vars("opencode") {
                    command.env_remove(name);
                }
                #[cfg(unix)]
                apply_catalog_child_pre_exec(&mut command);
                let mut endpoint = ManagedAccountEndpoint::spawn(
                    explicit_endpoint.unwrap_or_default(),
                    command,
                    |error| DaemonError::LocalTransport {
                        operation: "ensure_opencode_account_endpoint",
                        message: format!(
                            "failed to start profile-specific OpenCode server: {error}"
                        ),
                    },
                )?;
                if endpoint.endpoint.is_empty() {
                    endpoint.announced_endpoint =
                        Some(capture_announced_opencode_endpoint(&mut endpoint.child));
                }
                endpoint.opencode_startup = Some(startup);
                endpoint.opencode_notes = Some(notes);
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

const MAX_ANNOUNCEMENT_LINE_BYTES: usize = 512;

fn parse_announced_opencode_endpoint(line: &str) -> Option<String> {
    let line = line.trim();
    let rest = line.strip_prefix("opencode server listening on ")?;
    let rest = rest.strip_prefix("http://")?;
    let (host, port_str) = rest.rsplit_once(':')?;
    let port_str = port_str.trim_end_matches('/');
    let port: u16 = port_str.parse().ok().filter(|&port| port > 0)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host {
        "127.0.0.1" | "localhost" | "0.0.0.0" => Some(format!("http://127.0.0.1:{port}")),
        "::1" | "::" => Some(format!("http://[::1]:{port}")),
        _ => None,
    }
}

/// Reads `opencode serve`'s stdout until it announces its OS-assigned loopback
/// listening URL, then continues draining stdout until EOF so the pipe buffer
/// can never fill and stall the child. Never retains arbitrary provider output.
fn capture_announced_opencode_endpoint(child: &mut Child) -> Arc<Mutex<Option<String>>> {
    let announced = Arc::new(Mutex::new(None));
    let Some(mut stdout) = child.stdout.take() else {
        return announced;
    };
    let slot = announced.clone();
    let _ = std::thread::Builder::new()
        .name("opencode-catalog-stdout".to_string())
        .spawn(move || {
            let mut chunk = [0_u8; 4096];
            let mut line = Vec::<u8>::new();
            let mut line_overflowed = false;
            let mut found = false;
            while let Ok(count) = stdout.read(&mut chunk) {
                if count == 0 {
                    break;
                }
                if found {
                    continue;
                }
                for &byte in &chunk[..count] {
                    if byte == b'\n' {
                        if !line_overflowed {
                            let text = String::from_utf8_lossy(&line);
                            if let Some(url) = parse_announced_opencode_endpoint(&text) {
                                if let Ok(mut guard) = slot.lock() {
                                    *guard = Some(url);
                                }
                                found = true;
                                line.clear();
                                break;
                            }
                        }
                        line.clear();
                        line_overflowed = false;
                    } else if !line_overflowed {
                        if line.len() < MAX_ANNOUNCEMENT_LINE_BYTES {
                            line.push(byte);
                        } else {
                            line_overflowed = true;
                        }
                    }
                }
            }
            if !found && !line_overflowed && !line.is_empty() {
                let text = String::from_utf8_lossy(&line);
                if let Some(url) = parse_announced_opencode_endpoint(&text) {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(url);
                    }
                }
            }
        });
    announced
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

    #[test]
    fn row1427_catalog_launch_uses_dynamic_port_zero_by_default_and_honors_port_range() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = crate::test_support::TestWorktree::new("opencode-catalog-port-zero");
        let fake_bin = root.path().join("opencode");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").unwrap();

        let prev_bin = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let prev_range = std::env::var_os("CHARIOX_OPENCODE_PORT_RANGE");
        let prev_port = std::env::var_os("CHARIOX_OPENCODE_PORT");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &fake_bin);
        std::env::remove_var("CHARIOX_OPENCODE_PORT_RANGE");
        std::env::set_var("CHARIOX_OPENCODE_PORT", "43210");

        let request = crate::provider::LaunchProviderRequest::new(
            "provider-account",
            "opencode",
            "opencode",
            "default",
            "default",
        );
        let dynamic = super::super::plan_opencode_catalog_launch_unlocked(&request)
            .expect("dynamic catalog launch should resolve");
        assert_eq!(
            dynamic.pty_args,
            vec!["serve", "--hostname", "127.0.0.1", "--port", "0"]
        );
        assert_eq!(dynamic.structured_endpoint, None);
        assert!(!dynamic.pty_env.contains_key("OPENCODE_PURE"));

        // Row 2144: with own tools the list must not wait minutes for their package.
        let config = root.path().join("config");
        std::fs::create_dir_all(config.join("opencode/tools")).unwrap();
        std::fs::write(config.join("opencode/tools/own.ts"), "").unwrap();
        let own_tools = request.clone().with_provider_account_env(BTreeMap::from([(
            "XDG_CONFIG_HOME".into(),
            config.display().to_string(),
        )]));
        let listed = super::super::plan_opencode_catalog_launch_unlocked(&own_tools).unwrap();
        assert_eq!(listed.pty_env["OPENCODE_PURE"], "1");
        assert_eq!(listed.pty_env["npm_config_registry"], "http://127.0.0.1:1/");

        let reserved_port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::env::set_var(
            "CHARIOX_OPENCODE_PORT_RANGE",
            format!("{reserved_port}-{reserved_port}"),
        );
        let ranged = super::super::plan_opencode_catalog_launch_unlocked(&request)
            .expect("ranged catalog launch should resolve");
        assert_eq!(
            ranged.pty_args,
            vec![
                "serve",
                "--hostname",
                "127.0.0.1",
                "--port",
                &reserved_port.to_string(),
            ]
        );
        assert_eq!(
            ranged.structured_endpoint.as_deref(),
            Some(format!("http://127.0.0.1:{reserved_port}").as_str())
        );

        match prev_bin {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_BIN", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
        match prev_range {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_PORT_RANGE", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_PORT_RANGE"),
        }
        match prev_port {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_PORT", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_PORT"),
        }
    }

    #[test]
    fn row1427_parse_announced_opencode_endpoint_accepts_loopback_and_rejects_external() {
        assert_eq!(
            parse_announced_opencode_endpoint(
                "opencode server listening on http://127.0.0.1:43210\n"
            )
            .as_deref(),
            Some("http://127.0.0.1:43210")
        );
        assert_eq!(
            parse_announced_opencode_endpoint(
                "opencode server listening on http://localhost:4096\r\n"
            )
            .as_deref(),
            Some("http://127.0.0.1:4096")
        );
        assert_eq!(
            parse_announced_opencode_endpoint("opencode server listening on http://[::1]:4096")
                .as_deref(),
            Some("http://[::1]:4096")
        );
        assert_eq!(
            parse_announced_opencode_endpoint("opencode server listening on http://127.0.0.1:0"),
            None
        );
        assert_eq!(
            parse_announced_opencode_endpoint(
                "opencode server listening on http://evil.example:4096"
            ),
            None
        );
        assert_eq!(
            parse_announced_opencode_endpoint(
                "Warning: OPENCODE_SERVER_PASSWORD is not set; server is unsecured."
            ),
            None
        );
    }

    #[test]
    fn row1427_serve_error_on_non_listening_ephemeral_client_port_is_classified_as_address_in_use()
    {
        // Hold an ephemeral port with a connected outbound client socket (NOT a listener):
        // connect_timeout gets ECONNREFUSED, while TcpListener::bind gets AddrInUse.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let server_addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(server_addr).unwrap();
        let _accepted = listener.accept().unwrap();
        let client_port = client.local_addr().unwrap().port();
        assert!(
            TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, client_port)),
                Duration::from_millis(50),
            )
            .is_err(),
            "outbound client ephemeral port must not accept incoming TCP connections"
        );

        let mut child = crate::process_spawn::command("sh")
            .args([
                "-c",
                "printf '\\033[91m\\033[1mError: \\033[0mUnexpected error\\n\\nServeError\\n' >&2; exit 1",
            ])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let diagnostic = ProviderStartupDiagnostic::capture(&mut child, true);
        let status = child.wait().unwrap();
        let err = OpenCodeCatalogStartup {
            executable: "opencode-test-missing".to_string(),
            port: client_port,
        }
        .failure(Some(status), &diagnostic);
        assert_eq!(
            message(err),
            format!(
                "Another program is using port {client_port}. Retry to start OpenCode on a free port."
            )
        );
        drop(client);
    }

    #[test]
    fn row1427_account_endpoints_discovers_announced_port_and_drains_large_stdout() {
        use std::io::Write as _;

        // Local stub server answering GET /global/health with {"healthy":true}.
        let health_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let health_port = health_listener.local_addr().unwrap().port();
        let stop_server = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = stop_server.clone();
        health_listener.set_nonblocking(true).unwrap();
        let server_thread = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !stop_clone.load(std::sync::atomic::Ordering::Acquire)
                && std::time::Instant::now() < deadline
            {
                match health_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut buf = [0_u8; 512];
                        let _ = stream.read(&mut buf);
                        let body = r#"{"healthy":true,"version":"1.19.0"}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let endpoints = AccountEndpoints::new("opencode.catalog.test");
        let resolved = endpoints
            .ensure(
                "owner\0default".to_string(),
                endpoint_is_healthy,
                Duration::from_secs(5),
                move || {
                    let mut command = crate::process_spawn::command("sh");
                    command
                        .args([
                            "-c",
                            &format!(
                                "printf 'Warning: OPENCODE_SERVER_PASSWORD is not set; server is unsecured.\\n'; \
                                 printf 'opencode server listening on http://127.0.0.1:{health_port}\\n'; \
                                 head -c 131072 /dev/zero | tr '\\0' 'x'; \
                                 sleep 30"
                            ),
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    let mut ep = ManagedAccountEndpoint::spawn(String::new(), command, |error| {
                        DaemonError::LocalTransport {
                            operation: "test_spawn",
                            message: error.to_string(),
                        }
                    })?;
                    ep.announced_endpoint =
                        Some(capture_announced_opencode_endpoint(&mut ep.child));
                    Ok(ep)
                },
            )
            .expect("dynamic announced endpoint should become healthy");
        assert_eq!(resolved, format!("http://127.0.0.1:{health_port}"));

        endpoints.shutdown();
        stop_server.store(true, std::sync::atomic::Ordering::Release);
        let _ = server_thread.join();
    }
}
