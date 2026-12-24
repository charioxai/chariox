//! Row 583: local Docker slices receive all authenticated owner provider accounts at start
//! through the tracked account copy path, reusing installed copies on restart/spawn and copying
//! zero logins on offload kernels.

#[cfg(unix)]
use super::*;
#[cfg(unix)]
use crate::account_profile::{ProviderAccountAuthState, ProviderAccountMaterializationTargetKind};
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
#[cfg(unix)]
use crate::config::{CredentialVaultBackend, DaemonConfig, RoomEnvironmentWorkerBinding};
#[cfg(unix)]
use crate::local::{
    CreateSliceRequest, LocalDaemonRequest, LocalDaemonResponse, SliceCreateBase, SliceRefRequest,
};
#[cfg(unix)]
use crate::runtime::command::KernelCaller;
#[cfg(unix)]
use crate::runtime::router::CommandRouter;
#[cfg(unix)]
use crate::slice::{
    local_docker_private_relay_token, SliceBackendKind, SliceDisplayMode, SliceLocalDockerPorts,
    SliceRecord, SliceStatus,
};
#[cfg(unix)]
use crate::slice_provider_auth::SliceProviderAuthState;
#[cfg(unix)]
use crate::test_support::TestTempDir;
#[cfg(unix)]
use chariox_relay::{RelayConfig, RelayServer};
#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use tokio::sync::{watch, Mutex};
#[cfg(unix)]
use tokio::task::JoinHandle;
#[cfg(unix)]
use tokio::time::{sleep, Duration};

#[cfg(unix)]
struct EnvGuard(Vec<(&'static str, Option<OsString>)>);

#[cfg(unix)]
impl EnvGuard {
    fn capture(names: &[&'static str]) -> Self {
        Self(
            names
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect(),
        )
    }
}

#[cfg(unix)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (name, previous) in self.0.drain(..).rev() {
            match previous {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

#[cfg(unix)]
struct SliceInstallFixture {
    _env_lock: crate::env_lock::EnvGuard,
    _env_guard: EnvGuard,
    root: TestTempDir,
    home_app: Arc<Mutex<crate::app::DaemonApp>>,
    home_router: Arc<CommandRouter>,
    worker_router: Arc<CommandRouter>,
    slice: SliceRecord,
    vault_path: PathBuf,
    claude_log: PathBuf,
    codex_log: PathBuf,
    shutdown: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

#[cfg(unix)]
impl SliceInstallFixture {
    async fn start(name: &str, claude_vault_backend: CredentialVaultBackend) -> Self {
        let env_lock = crate::env_lock::lock();
        let env_guard = EnvGuard::capture(&[
            "HOME",
            "PATH",
            "CHARIOX_SLICE_ROOT",
            "CHARIOX_SLICE_DOCKER_PROVISIONER",
            "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
            "CHARIOX_SLICE_DOCKER_BROKER_FD",
            "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED",
            "CHARIOX_CLAUDE_BIN",
            "CHARIOX_CODEX_BIN",
            "CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT",
            "CHARIOX_HOME",
            "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
            "CHARIOX_MANAGED_KERNEL_PURPOSE",
            "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
        ]);
        for key in [
            "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
            "CHARIOX_SLICE_DOCKER_BROKER_FD",
            "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED",
            "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
            "CHARIOX_MANAGED_KERNEL_PURPOSE",
            "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
        ] {
            std::env::remove_var(key);
        }
        std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");

        let root = TestTempDir::new(name);
        let bin_dir = root.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("create fake bin dir");
        let fake_docker = bin_dir.join("docker");
        std::fs::write(
            &fake_docker,
            concat!(
                "#!/bin/sh\n",
                "case \"$1\" in\n",
                "  ps) printf 'chariox-slice-dev\\n' ;;\n",
                "  inspect) printf '2147483648\\n' ;;\n",
                "  info) printf '17179869184\\n' ;;\n",
                "esac\n",
                "exit 0\n",
            ),
        )
        .expect("write fake docker");
        std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o700))
            .expect("chmod fake docker");
        let mut paths = vec![bin_dir];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        std::env::set_var(
            "PATH",
            std::env::join_paths(paths).expect("join PATH with fake docker"),
        );

        let provisioner = root.path().join("slice-provisioner.sh");
        std::fs::write(&provisioner, "#!/bin/sh\nexit 0\n").expect("write no-op provisioner");
        std::fs::set_permissions(&provisioner, std::fs::Permissions::from_mode(0o700))
            .expect("chmod provisioner");
        std::env::set_var("CHARIOX_SLICE_DOCKER_PROVISIONER", &provisioner);

        let claude_log = root.path().join("claude-verify.log");
        let fake_claude = root.path().join("fake-claude.sh");
        std::fs::write(
            &fake_claude,
            format!(
                concat!(
                    "#!/bin/sh\n",
                    "printf 'verify\\n' >> '{}'\n",
                    "[ -n \"$CLAUDE_CODE_OAUTH_TOKEN\" ] || exit 1\n",
                    "printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1,\"usage\":{{\"output_tokens\":4}},\"result\":\"CHARIOX_AUTH_OK\"}}'\n"
                ),
                claude_log.display()
            ),
        )
        .expect("write fake claude");
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o700))
            .expect("chmod fake claude");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &fake_claude);

        let codex_log = root.path().join("codex-verify.log");
        let fake_codex = root.path().join("fake-codex.sh");
        std::fs::write(
            &fake_codex,
            format!(
                concat!(
                    "#!/bin/sh\n",
                    "printf '%s\\n' \"$*\" >> '{}'\n",
                    "[ \"$1 $2\" = 'login status' ] || exit 2\n",
                    "[ -s \"$CODEX_HOME/auth.json\" ] || exit 1\n"
                ),
                codex_log.display()
            ),
        )
        .expect("write fake codex");
        std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o700))
            .expect("chmod fake codex");
        std::env::set_var("CHARIOX_CODEX_BIN", &fake_codex);

        let home_dir = root.path().join("home");
        let worker_dir = root.path().join("worker");
        std::fs::create_dir_all(&home_dir).expect("create home dir");
        std::fs::create_dir_all(&worker_dir).expect("create worker dir");
        std::env::set_var("CHARIOX_SLICE_ROOT", home_dir.join("slices"));
        let vault_path = home_dir.join("vault.enc");

        let mut home_config = DaemonConfig::for_tests();
        home_config.daemon_id = format!("home-{name}");
        home_config.host_machine_id = format!("machine-{name}");
        home_config.user_config_path = home_dir.join("config.toml");
        home_config.user_config.state.path = Some(home_dir.join("state.db").display().to_string());
        home_config.user_config.history.operational.path =
            Some(home_dir.join("history.db").display().to_string());
        home_config.user_config.credential_vault.backend = claude_vault_backend;
        home_config.user_config.credential_vault.path = vault_path.display().to_string();
        home_config = home_config.with_session_history_root(home_dir.join("sessions"));
        if claude_vault_backend == CredentialVaultBackend::CharioxEncrypted {
            crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, "test-passphrase")
                .expect("create encrypted vault");
            crate::secret::unlock_chariox_encrypted_vault(
                &vault_path,
                "test-passphrase",
                crate::secret::VaultUnlockLease::KernelShutdown,
            )
            .expect("unlock encrypted vault");
        }

        let home_app = Arc::new(Mutex::new(
            crate::app::DaemonApp::bootstrap(home_config.clone()).expect("bootstrap home app"),
        ));
        let home_config_projection = home_app.lock().await.config_projection_store();
        let home_router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::clone(&home_app),
            2,
        ));

        let create_response = execute_slice_request(
            &home_router.runtime_state(),
            &home_config_projection,
            None,
            &KernelCaller::default(),
            None,
            LocalDaemonRequest::CreateSlice(CreateSliceRequest {
                source_slice_ref: None,
                name: "dev".to_string(),
                backend: SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: SliceDisplayMode::Headless,
                display_backend: Default::default(),
                workspace_id: Some("workspace-1".to_string()),
                worktree_id: Some("worktree-1".to_string()),
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                base: Some(SliceCreateBase::Clean),
            }),
        )
        .await
        .expect("CreateSlice should succeed");
        let LocalDaemonResponse::SliceCreated { mut slice } = create_response else {
            panic!("expected SliceCreated");
        };
        assert!(
            slice.provider_auth.is_empty(),
            "CreateSliceRequest.provider_auth starts empty"
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind private slice relay");
        let relay_addr = listener.local_addr().expect("relay addr");
        let relay_token = local_docker_private_relay_token(&slice);
        slice.local_docker_ports = Some(SliceLocalDockerPorts {
            codex: 43252,
            opencode: 43140,
            kernel: 53119,
            mcp: 53120,
            relay: relay_addr.port(),
            novnc: 16080,
            codex_range_start: 43362,
            opencode_range_start: 43200,
        });
        home_app
            .lock()
            .await
            .slices()
            .restore_records(vec![slice.clone()]);

        let relay = Arc::new(RelayServer::new(RelayConfig {
            host: relay_addr.ip().to_string(),
            port: relay_addr.port(),
            shared_token: Some(relay_token.clone()),
        }));
        let relay_registry = relay.registry();
        let (shutdown, receiver) = watch::channel(false);
        let mut tasks = Vec::new();
        let mut relay_shutdown = receiver.clone();
        tasks.push(tokio::spawn(async move {
            relay
                .run_listener_until(listener, async {
                    let _ = relay_shutdown.changed().await;
                })
                .await
                .expect("relay should shut down cleanly");
        }));

        let mut worker_config = DaemonConfig::for_tests();
        worker_config.daemon_id = slice.worker_kernel_ref.clone();
        worker_config.host_machine_id = format!("slice:{}", slice.id);
        worker_config.user_config_path = worker_dir.join("config.toml");
        worker_config.user_config.state.path =
            Some(worker_dir.join("state.db").display().to_string());
        worker_config.user_config.history.operational.path =
            Some(worker_dir.join("history.db").display().to_string());
        worker_config.user_config.credential_vault.backend = CredentialVaultBackend::ProcessMemory;
        worker_config.user_config.credential_vault.path =
            worker_dir.join("vault.mem").display().to_string();
        worker_config.relay_url = Some(format!("ws://{relay_addr}"));
        worker_config.relay_token = Some(relay_token);
        worker_config.relay_heartbeat_ms = 50;
        worker_config.accept_remote_leases = true;
        worker_config.room_environment_worker_binding = Some(RoomEnvironmentWorkerBinding {
            home_kernel_id: home_config.daemon_id.clone(),
            home_public_key: home_config.relay_public_key.clone(),
            session_id: "session-slice-install".to_string(),
            slice_id: slice.id.clone(),
            provisioned_slice_id: Some(slice.id.clone()),
        });
        worker_config = worker_config.with_session_history_root(worker_dir.join("sessions"));

        let worker_app = Arc::new(Mutex::new(
            crate::app::DaemonApp::bootstrap(worker_config).expect("bootstrap worker app"),
        ));
        let worker_relay_state = worker_app.lock().await.relay_client_state();
        let worker_router = Arc::new(CommandRouter::with_interactive_capacity(worker_app, 2));
        tasks.push(tokio::spawn(
            crate::transport::relay_client::run_daemon_relay_connector_with_router(
                Arc::clone(&worker_router),
                worker_relay_state,
                receiver,
            ),
        ));

        for _ in 0..200 {
            if relay_registry
                .read()
                .await
                .daemon(&slice.worker_kernel_ref)
                .is_some()
            {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        assert!(
            relay_registry
                .read()
                .await
                .daemon(&slice.worker_kernel_ref)
                .is_some(),
            "slice worker must register on private relay before StartSlice"
        );

        Self {
            _env_lock: env_lock,
            _env_guard: env_guard,
            root,
            home_app,
            home_router,
            worker_router,
            slice,
            vault_path,
            claude_log,
            codex_log,
            shutdown,
            tasks,
        }
    }

    async fn seed_claude_vault_account(&self, label: &str) -> String {
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let profiles = self
            .home_router
            .runtime_state()
            .provider_account_profile_registry()
            .clone();
        let profile = profiles
            .create_managed(owner, "claude", label)
            .expect("create claude profile");
        let config = self.home_router.runtime_state().config_snapshot().await;
        crate::provider::store_provider_account_credential(
            &config,
            owner,
            "claude",
            &profile.profile_id,
            "sk-ant-oat01-TESTONLY-slice-install-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            false,
        )
        .expect("store claude vault token");
        profiles
            .update_observation(
                owner,
                "claude",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("owner@example.test".to_string()),
                Some("max".to_string()),
                None,
                None,
            )
            .expect("mark claude authenticated");
        profile.profile_id
    }

    fn seed_codex_native_account(&self, label: &str) -> String {
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        let profiles = self
            .home_router
            .runtime_state()
            .provider_account_profile_registry()
            .clone();
        let profile = profiles
            .create_managed(owner, "codex", label)
            .expect("create codex profile");
        let environment = profiles
            .resolve_environment(owner, "codex", &profile.profile_id)
            .expect("resolve codex environment");
        std::fs::write(
            Path::new(&environment["CODEX_HOME"]).join("auth.json"),
            r#"{"tokens":{"access_token":"synthetic-slice-codex-token"}}"#,
        )
        .expect("write codex auth.json");
        profiles
            .update_observation(
                owner,
                "codex",
                &profile.profile_id,
                ProviderAccountAuthState::Authenticated,
                Some("codex-owner@example.test".to_string()),
                Some("pro".to_string()),
                None,
                None,
            )
            .expect("mark codex authenticated");
        profile.profile_id
    }

    async fn start_slice(&self) -> Result<SliceRecord, DaemonError> {
        let config_projection = self.home_app.lock().await.config_projection_store();
        let response = execute_slice_request(
            &self.home_router.runtime_state(),
            &config_projection,
            None,
            &KernelCaller::default(),
            None,
            LocalDaemonRequest::StartSlice(SliceRefRequest {
                slice_ref: self.slice.id.clone(),
                interactive: false,
            }),
        )
        .await?;
        let LocalDaemonResponse::SliceStarted { slice } = response else {
            panic!("expected SliceStarted");
        };
        Ok(slice)
    }

    fn verify_count(path: &Path) -> usize {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count()
    }

    async fn teardown(mut self) {
        self.home_router
            .runtime_state()
            .stop_slice_private_relay_home_connection(&self.slice.id)
            .await;
        let _ = self.shutdown.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
            let _ = task.await;
        }
        if self.vault_path.exists() {
            let _ = crate::secret::lock_chariox_encrypted_vault(&self.vault_path);
        }
        drop(self.root);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_docker_slice_start_installs_all_owner_accounts_and_reuses_them_on_restart_and_spawn()
{
    crate::test_support::isolated_env_test!();
    let fixture =
        SliceInstallFixture::start("r583-install-all", CredentialVaultBackend::CharioxEncrypted)
            .await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let claude_id = fixture.seed_claude_vault_account("Claude Owner").await;
    let codex_id = fixture.seed_codex_native_account("Codex Owner");
    // Unauthenticated profile must not be copied.
    let signed_out = fixture
        .home_router
        .runtime_state()
        .provider_account_profile_registry()
        .create_managed(owner, "opencode", "Signed out")
        .expect("create signed-out opencode profile");

    let started = fixture
        .start_slice()
        .await
        .expect("StartSlice should install all owner accounts and succeed");
    assert_eq!(started.status, SliceStatus::Running);
    let worker_kernel_id = started
        .worker_kernel_id
        .clone()
        .expect("started slice should record worker_kernel_id");

    // (a) Home records Copy/Materialized for both Claude and Codex.
    let home_profiles = fixture
        .home_router
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let claude_profile = home_profiles
        .get(owner, "claude", &claude_id)
        .expect("home claude profile");
    assert!(
        claude_profile.is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            &worker_kernel_id,
        ),
        "home must record Copy/Materialized for Claude: {:?}",
        claude_profile.materializations
    );
    let codex_profile = home_profiles
        .get(owner, "codex", &codex_id)
        .expect("home codex profile");
    assert!(
        codex_profile.is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            &worker_kernel_id,
        ),
        "home must record Copy/Materialized for Codex: {:?}",
        codex_profile.materializations
    );
    let opencode_profile = home_profiles
        .get(owner, "opencode", &signed_out.profile_id)
        .expect("home opencode profile");
    assert!(
        !opencode_profile.is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            &worker_kernel_id,
        ),
        "signed-out profile must not be copied"
    );

    // Worker holds transferred copies of both Claude and Codex.
    let worker_profiles = fixture
        .worker_router
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let home_kernel_id = fixture
        .home_router
        .runtime_state()
        .config_snapshot()
        .await
        .daemon_id;
    assert!(
        worker_profiles
            .transferred_profile(owner, "claude", &home_kernel_id, &claude_id)
            .expect("lookup worker claude copy")
            .is_some(),
        "worker must hold transferred Claude copy"
    );
    assert!(
        worker_profiles
            .transferred_profile(owner, "codex", &home_kernel_id, &codex_id)
            .expect("lookup worker codex copy")
            .is_some(),
        "worker must hold transferred Codex copy"
    );

    // slice.provider_auth updated for both Claude and Codex.
    assert!(
        started.provider_auth.iter().any(|summary| {
            summary.provider == "claude"
                && summary.account_profile == claude_id
                && summary.state == SliceProviderAuthState::Authenticated
        }),
        "slice.provider_auth must include installed Claude account: {:?}",
        started.provider_auth
    );
    assert!(
        started.provider_auth.iter().any(|summary| {
            summary.provider == "codex"
                && summary.account_profile == codex_id
                && summary.state == SliceProviderAuthState::Authenticated
        }),
        "slice.provider_auth must include installed Codex account: {:?}",
        started.provider_auth
    );

    // Audit log emitted for auth.install.
    let audit = fixture
        .home_router
        .runtime_state()
        .list_slice_audit_events(&started.id, Some(50))
        .expect("list slice audit events");
    assert!(
        audit.iter().any(|event| {
            event.payload["action"] == "auth.install"
                && event.payload["outcome"] == "completed"
                && event.payload["provider"] == "claude"
        }),
        "audit log must record completed claude auth.install: {audit:?}"
    );
    assert!(
        audit.iter().any(|event| {
            event.payload["action"] == "auth.install"
                && event.payload["outcome"] == "completed"
                && event.payload["provider"] == "codex"
        }),
        "audit log must record completed codex auth.install: {audit:?}"
    );

    assert_eq!(SliceInstallFixture::verify_count(&fixture.claude_log), 1);
    assert_eq!(SliceInstallFixture::verify_count(&fixture.codex_log), 1);

    // (b) Subsequent start reuses tracked copies without re-copying.
    fixture
        .home_router
        .runtime_state()
        .mark_slice_stopped(&started.id)
        .expect("mark slice stopped before restart");
    let restarted = fixture
        .start_slice()
        .await
        .expect("subsequent StartSlice should succeed without re-copying");
    assert_eq!(restarted.status, SliceStatus::Running);
    assert_eq!(
        SliceInstallFixture::verify_count(&fixture.claude_log),
        1,
        "restart must reuse tracked Claude copy without re-copying"
    );
    assert_eq!(
        SliceInstallFixture::verify_count(&fixture.codex_log),
        1,
        "restart must reuse tracked Codex copy without re-copying"
    );

    // Agent bound to the slice worker reuses the tracked copy without re-copying.
    let agent_id = {
        let mut app = fixture.home_app.lock().await;
        let (_session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .expect("create session");
        let agent_id = agent.id().to_string();
        app.agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                &agent_id,
                "claude",
                Some("claude-sonnet-4-6".to_string()),
                None,
                Some(claude_id.clone()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("set agent claude profile");
        app.agents_mut()
            .bind_remote_execution(
                &agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: worker_kernel_id.clone(),
                    worker_machine_id: started
                        .worker_machine_id
                        .clone()
                        .unwrap_or_else(|| "slice:dev".to_string()),
                    execution_lease_id: "lease-reuse".to_string(),
                    leased_agent_id: "leased-reuse".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: started.relay_endpoint.as_ref().map(|ep| ep.url.clone()),
                    relay_token: Some(local_docker_private_relay_token(&started)),
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("bind agent to slice worker");
        agent_id
    };
    fixture
        .home_router
        .runtime_state()
        .ensure_agent_account_on_worker(&agent_id)
        .await
        .expect("agent spawn/ensure must reuse already-installed tracked copy");
    assert_eq!(
        SliceInstallFixture::verify_count(&fixture.claude_log),
        1,
        "agent spawn must reuse tracked Claude copy without re-copying"
    );

    fixture.teardown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offload_kernel_local_docker_slice_start_copies_zero_owner_logins() {
    crate::test_support::isolated_env_test!();
    let fixture =
        SliceInstallFixture::start("r583-offload", CredentialVaultBackend::ProcessMemory).await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let claude_id = fixture.seed_claude_vault_account("Claude Offload").await;
    let codex_id = fixture.seed_codex_native_account("Codex Offload");

    // Configure confirmed offload_job managed bootstrap receipt so offload_worker_vault_default_enabled() == true.
    let process_home = fixture.root.path().join("managed-offload-process-home");
    let managed_home = process_home.join(".chariox");
    std::fs::create_dir_all(&managed_home).expect("create managed home");
    let receipt_path = managed_home.join("managed-bootstrap-receipt.json");
    let receipt_json = serde_json::json!({
        "schemaVersion": 3,
        "status": "confirmed",
        "environmentId": "offload-env-1",
        "machineId": "offload-machine-1",
        "kernelId": "offload-kernel-1",
        "generation": 1,
        "relayPublicKey": "offload-public-key",
        "runtimeReleaseDigest": format!("sha256:{}", "a".repeat(64)),
        "managedRepositoryRoot": "/home/chariox",
        "confirmedAt": "2026-11-30T00:00:00Z",
        "purpose": "offload_job"
    });
    std::fs::write(
        &receipt_path,
        serde_json::to_vec(&receipt_json).expect("serialize offload receipt"),
    )
    .expect("write offload receipt");
    std::fs::set_permissions(&receipt_path, std::fs::Permissions::from_mode(0o600))
        .expect("chmod receipt");
    std::env::set_var("HOME", &process_home);
    std::env::set_var("CHARIOX_HOME", &managed_home);
    std::env::set_var("CHARIOX_MANAGED_PROVIDER_TOPOLOGY", "shared_host");
    std::env::set_var("CHARIOX_MANAGED_KERNEL_PURPOSE", "offload_job");
    std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_RECEIPT", &receipt_path);
    assert!(
        crate::managed_bootstrap::offload_worker_vault_default_enabled(),
        "test must run with offload_worker_vault_default_enabled() == true"
    );

    let started = fixture
        .start_slice()
        .await
        .expect("offload kernel StartSlice should succeed without copying logins");
    assert_eq!(started.status, SliceStatus::Running);
    assert!(
        started.provider_auth.is_empty(),
        "offload slice must receive zero provider auth entries: {:?}",
        started.provider_auth
    );
    let worker_profiles = fixture
        .worker_router
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let authenticated_worker_profiles: Vec<_> = worker_profiles
        .list(owner, None)
        .expect("list worker profiles")
        .into_iter()
        .filter(|profile| profile.auth_state == ProviderAccountAuthState::Authenticated)
        .collect();
    assert!(
        authenticated_worker_profiles.is_empty(),
        "offload slice worker must receive zero authenticated provider accounts: {authenticated_worker_profiles:?}"
    );
    let home_kernel_id = fixture
        .home_router
        .runtime_state()
        .config_snapshot()
        .await
        .daemon_id;
    assert!(
        worker_profiles
            .transferred_profile(owner, "claude", &home_kernel_id, &claude_id)
            .expect("lookup worker claude copy")
            .is_none(),
        "offload slice worker must not receive a Claude copy"
    );
    assert!(
        worker_profiles
            .transferred_profile(owner, "codex", &home_kernel_id, &codex_id)
            .expect("lookup worker codex copy")
            .is_none(),
        "offload slice worker must not receive a Codex copy"
    );
    let home_profiles = fixture
        .home_router
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let worker_kernel_id = started
        .worker_kernel_id
        .as_deref()
        .unwrap_or(&started.worker_kernel_ref);
    assert!(!home_profiles
        .get(owner, "claude", &claude_id)
        .unwrap()
        .is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            worker_kernel_id
        ));
    assert!(!home_profiles
        .get(owner, "codex", &codex_id)
        .unwrap()
        .is_installed_at(
            ProviderAccountMaterializationTargetKind::Copy,
            worker_kernel_id
        ));
    assert_eq!(SliceInstallFixture::verify_count(&fixture.claude_log), 0);
    assert_eq!(SliceInstallFixture::verify_count(&fixture.codex_log), 0);

    fixture.teardown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_docker_slice_start_fails_clearly_when_vault_is_locked() {
    crate::test_support::isolated_env_test!();
    let fixture = SliceInstallFixture::start(
        "r583-locked-vault",
        CredentialVaultBackend::CharioxEncrypted,
    )
    .await;
    let _claude_id = fixture.seed_claude_vault_account("Claude Locked").await;
    crate::secret::lock_chariox_encrypted_vault(&fixture.vault_path)
        .expect("lock encrypted vault before StartSlice");

    let error = fixture.start_slice().await.expect_err(
        "locked Vault must fail StartSlice clearly instead of silently dropping Claude",
    );
    match &error {
        DaemonError::ProviderAccountCopy { code, message, .. } => {
            assert_eq!(*code, "provider_account_copy_vault_locked", "{error}");
            assert!(
                message.to_ascii_lowercase().contains("unlock"),
                "error must explain what to do next: {message}"
            );
        }
        other => panic!("expected ProviderAccountCopy vault_locked error, got: {other:?}"),
    }
    let slice = fixture
        .home_router
        .runtime_state()
        .resolve_slice(&fixture.slice.id)
        .expect("resolve failed slice");
    assert_ne!(
        slice.status,
        SliceStatus::Running,
        "slice must not be marked Running when owner account installation failed"
    );

    fixture.teardown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_docker_slice_start_fails_clearly_when_owner_account_is_not_portable() {
    crate::test_support::isolated_env_test!();
    let fixture = SliceInstallFixture::start(
        "r583-non-portable",
        CredentialVaultBackend::CharioxEncrypted,
    )
    .await;
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    let profiles = fixture
        .home_router
        .runtime_state()
        .provider_account_profile_registry()
        .clone();
    let bare_claude = profiles
        .create_managed(owner, "claude", "Native Only Claude")
        .expect("create native-only claude profile");
    profiles
        .update_observation(
            owner,
            "claude",
            &bare_claude.profile_id,
            ProviderAccountAuthState::Authenticated,
            Some("native@example.test".to_string()),
            None,
            None,
            None,
        )
        .expect("mark native-only claude authenticated without vault setup token");

    let error = fixture
        .start_slice()
        .await
        .expect_err("non-portable authenticated account must fail StartSlice clearly");
    match &error {
        DaemonError::ProviderAccountCopy { code, message, .. } => {
            assert_eq!(*code, "provider_account_copy_profile", "{error}");
            assert!(
                message.contains(&bare_claude.profile_id)
                    && message.contains("claude")
                    && message.contains("Provider Accounts"),
                "error must name the account and actionable next step: {message}"
            );
        }
        other => panic!("expected ProviderAccountCopy profile error, got: {other:?}"),
    }
    let slice = fixture
        .home_router
        .runtime_state()
        .resolve_slice(&fixture.slice.id)
        .expect("resolve failed slice");
    assert_ne!(slice.status, SliceStatus::Running);

    fixture.teardown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_docker_slice_start_with_zero_owner_accounts_is_a_clean_noop() {
    crate::test_support::isolated_env_test!();
    let fixture = SliceInstallFixture::start(
        "r583-zero-accounts",
        CredentialVaultBackend::CharioxEncrypted,
    )
    .await;

    let started = fixture
        .start_slice()
        .await
        .expect("StartSlice with zero owner accounts must be a clean no-op");
    assert_eq!(started.status, SliceStatus::Running);
    assert!(started.provider_auth.is_empty());
    assert_eq!(SliceInstallFixture::verify_count(&fixture.claude_log), 0);
    assert_eq!(SliceInstallFixture::verify_count(&fixture.codex_log), 0);

    fixture.teardown().await;
}
