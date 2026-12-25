use super::*;
#[allow(unused_imports)]
use crate::app::DaemonAppLifecycleExt as _;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use chariox_relay::{
    RelayAction, RelayAuthVerifier, RelayConfig, RelayServer, RelaySubjectKind, RelayTokenClaims,
    ScopedTokenVerifier,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration};

mod alias_execution;
mod batch;
mod cleanup;
mod computer_input;
mod controller;
mod controller_cancellation;
mod controller_compatibility;
mod controller_configuration;
mod controller_configuration_cancellation;
mod controller_configuration_queue;
mod controller_configuration_recovery;
mod controller_contention;
mod controller_events;
mod controller_history_queue;
mod controller_integrations;
mod controller_lifecycle_cancellation;
mod controller_mutations;
mod controller_native_observation;
mod controller_navigation_queue;
mod controller_observations;
mod controller_recovery;
mod controller_response_loss;
mod controller_stale_element;
mod controller_start_admission;
mod controller_upload_cancellation;
mod controller_upload_recovery;
mod controller_worker_mcp;
mod display;
mod forwarded_delete;
mod lease_release;
mod leased_run_settle;
mod leased_wakes;
mod room_action_latency;
mod room_home_local_slice;
mod room_remote_agent_home_slice;
mod room_secret;
mod room_slice_cross_placement;
mod screenshot;
mod screenshot_region;
mod session;
mod spawn_answer;

pub(super) async fn controller_placement_lifecycle() {
    controller::controller_scenario(false).await;
}

// MP-08/MP-10: this in-process worker requires the same Git CWD as a real kernel.
// The enclosing placement fixture owns the process-wide environment guard.
struct WorkerWorkingDirectory(std::path::PathBuf);

impl WorkerWorkingDirectory {
    fn enter(path: &std::path::Path) -> Self {
        let previous = std::env::current_dir().expect("fixture current directory");
        std::env::set_current_dir(path).expect("fixture worker Git directory");
        Self(previous)
    }
}

impl Drop for WorkerWorkingDirectory {
    fn drop(&mut self) {
        std::env::set_current_dir(&self.0).expect("restore external fixture directory");
    }
}

struct LiveWorker {
    // Restore CWD before dropping the retained worker Git fixture below.
    _working_directory: WorkerWorkingDirectory,
    _home_persistence_environment: Option<HomePersistenceEnvironment>,
    home: Arc<CommandRouter>,
    worker: Arc<CommandRouter>,
    rooms: Vec<String>,
    shutdown: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
    address: std::net::SocketAddr,
    relay_addresses: Vec<std::net::SocketAddr>,
    private_relay: bool,
    worktrees: Vec<std::path::PathBuf>,
    home_state: TestState,
    _worker_state: TestState,
}

impl LiveWorker {
    async fn start() -> Self {
        Self::start_with_private_relay(false).await
    }

    async fn start_with_private_relay(private_relay: bool) -> Self {
        Self::start_configured(private_relay, false).await
    }

    /// Row 497: the worker kernel starts through its daemon lifecycle, like a real kernel; its controller is the
    /// one the environment names.
    #[cfg(all(feature = "native-display", target_os = "linux"))]
    async fn start_through_daemon_lifecycle() -> Self {
        Self::start_configured_with_home_vault_and_worker_id(
            false,
            true,
            None,
            false,
            "environment-worker".to_string(),
            true,
            false,
            None,
            true,
        )
        .await
    }

    async fn start_configured(private_relay: bool, browser_controller: bool) -> Self {
        Self::start_configured_with_home_vault(private_relay, browser_controller, None, false).await
    }

    async fn start_configured_with_home_vault(
        private_relay: bool,
        browser_controller: bool,
        home_vault_backend: Option<crate::config::CredentialVaultBackend>,
        managed_slice_worker: bool,
    ) -> Self {
        Self::start_configured_with_home_vault_and_worker_id(
            private_relay,
            browser_controller,
            home_vault_backend,
            managed_slice_worker,
            "environment-worker".to_string(),
            true,
            false,
            None,
            false,
        )
        .await
    }

    /// MP-08/MP-10/MP-11: the home owner's passkey verifies sudo windows.
    async fn start_with_home_passkey(passkey: &str) -> Self {
        Self::start_configured_with_home_vault_and_worker_id(
            false,
            false,
            None,
            false,
            "environment-worker".to_string(),
            true,
            false,
            Some(passkey),
            false,
        )
        .await
    }

    async fn start_with_fresh_worker_identity() -> Self {
        let worker_kernel_id = format!(
            "environment-worker-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        );
        Self::start_configured_with_home_vault_and_worker_id(
            false,
            false,
            None,
            false,
            worker_kernel_id,
            true,
            false,
            None,
            false,
        )
        .await
    }

    // MP-08/MP-10/MP-11: keep the independent causal/placement inputs explicit at this boundary.
    #[allow(clippy::too_many_arguments)]
    async fn start_configured_with_home_vault_and_worker_id(
        private_relay: bool,
        browser_controller: bool,
        home_vault_backend: Option<crate::config::CredentialVaultBackend>,
        managed_slice_worker: bool,
        mut worker_kernel_id: String,
        isolate_home_persistence: bool,
        canonical_slice: bool,
        home_passkey: Option<&str>,
        daemon_lifecycle_worker: bool,
    ) -> Self {
        const HOME_TOKEN: &str = "environment-worker-fixture";
        // This isolated fixture's first slice is slice-1, owned by environment-home.
        const LOCAL_SLICE_TOKEN: &str = "slice-local-environment-home-slice-1";
        let mut home_state = TestState::new();
        let mut worker_state = TestState::new();
        session::init_test_repository(
            worker_state.worktree.path(),
            "README.md",
            "MP-08/MP-10 owned worker Git fixture\n",
        );
        let working_directory = WorkerWorkingDirectory::enter(worker_state.worktree.path());
        if let Some(backend) = home_vault_backend {
            home_state.config.user_config.credential_vault.backend = backend;
        }
        if let Some(passkey) = home_passkey {
            let vault = home_state.root.join("owner-passkey-vault.json");
            crate::secret::create_chariox_encrypted_vault_for_test(&vault, passkey).unwrap();
            let vault_config = &mut home_state.config.user_config.credential_vault;
            vault_config.backend = crate::config::CredentialVaultBackend::CharioxEncrypted;
            vault_config.path = vault.display().to_string();
        }
        let managed_record =
            managed_slice_worker.then(|| managed_slice_fixture_record(&home_state.config));
        if let Some(record) = &managed_record {
            worker_kernel_id = record.worker_kernel_ref.clone();
        }
        let slice_token = if managed_slice_worker {
            managed_slice_runtime_token(
                &worker_kernel_id,
                &home_state.config.host_machine_id,
                &worker_state.config.relay_public_key,
            )
        } else {
            LOCAL_SLICE_TOKEN.to_string()
        };
        let (shutdown, receiver) = watch::channel(false);
        let tokens = if private_relay {
            vec![slice_token.clone(), HOME_TOKEN.to_string()]
        } else {
            vec![HOME_TOKEN.to_string()]
        };
        let mut relays = Vec::new();
        let mut tasks = Vec::new();
        for token in tokens {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let relay_config = RelayConfig {
                host: address.ip().to_string(),
                port: address.port(),
                shared_token: (!managed_slice_worker).then(|| token.to_string()),
            };
            let relay = Arc::new(if managed_slice_worker {
                RelayServer::with_auth_verifier(
                    relay_config,
                    managed_slice_relay_auth(
                        &slice_token,
                        &worker_kernel_id,
                        &home_state.config.host_machine_id,
                        &worker_state.config.relay_public_key,
                    ),
                )
            } else {
                RelayServer::new(relay_config)
            });
            relays.push((Arc::clone(&relay), address));
            let mut relay_shutdown = receiver.clone();
            tasks.push(tokio::spawn(async move {
                relay
                    .run_listener_until(listener, async {
                        let _ = relay_shutdown.changed().await;
                    })
                    .await
                    .unwrap();
            }));
        }
        let address = relays[0].1;
        let worker_registry = relays[0].0.registry();
        let (home_relay, home_address) = relays.last().unwrap();
        let home_registry = home_relay.registry();

        for state in [&mut home_state, &mut worker_state] {
            state.config.relay_url = Some(format!("ws://{address}"));
            state.config.relay_token = Some("environment-worker-fixture".to_string());
            state.config.relay_heartbeat_ms = 50;
        }
        home_state.config.relay_url = Some(format!("ws://{home_address}"));
        if private_relay {
            worker_state.config.relay_token = Some(slice_token.clone());
        } else if managed_slice_worker {
            worker_state.config.relay_token = Some(slice_token.clone());
            worker_state.config.managed_slice_relay_owner_public_key =
                Some(home_state.config.relay_public_key.clone());
        }
        home_state.config.daemon_id = "environment-home".to_string();
        worker_state.config.daemon_id = worker_kernel_id.clone();
        worker_state.config.host_machine_id = if managed_slice_worker {
            home_state.config.host_machine_id.clone()
        } else {
            "slice:slice-1".to_string()
        };
        let home_persistence_environment = isolate_home_persistence.then(|| {
            let ambient_home = home_state.root.join("ambient-home");
            std::fs::create_dir_all(&ambient_home)
                .expect("Room environment ambient home should exist");
            HomePersistenceEnvironment::set("CHARIOX_HOME", ambient_home.as_os_str())
        });
        let (home, rooms) = home_state.router();
        let home = Arc::new(home);
        if let Some(record) = managed_record {
            home.app.lock().await.slices().restore_records(vec![record]);
        }
        if canonical_slice {
            create_desktop(&home, "desktop").await;
            let slices = home.app.lock().await.slices().clone();
            let slice = slices.resolve("desktop").unwrap();
            worker_kernel_id = slice.worker_kernel_ref;
            worker_state.config.daemon_id = worker_kernel_id.clone();
            worker_state.config.host_machine_id = slice.owner_machine_id;
            slices
                .set_relay_endpoint(
                    "desktop",
                    Some(crate::slice::SliceRelayEndpoint {
                        url: format!("ws://{address}"),
                        private: false,
                    }),
                    1,
                )
                .unwrap();
            slices
                .set_worker_presence(
                    "desktop",
                    Some(worker_kernel_id.clone()),
                    Some(worker_state.config.host_machine_id.clone()),
                    vec!["managed-dev-stub".to_string()],
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
            // This worker runs in the fixture process, so its published slice
            // workspace is the real owned temp worktree rather than /workspace.
            let workspace = worker_state.worktree.path().display().to_string();
            assert!(worker_state.worktree.path().is_dir());
            slices
                .set_development_publication(
                    "desktop",
                    crate::slice::SliceDevelopmentPublication {
                        publication_id: "canonical-alias-fixture".into(),
                        destination_root: workspace.clone(),
                        primary_repository_path: workspace.clone(),
                        repository_paths: vec![workspace],
                    },
                    crate::session::unix_epoch_ms(),
                )
                .unwrap();
        }
        if browser_controller {
            worker_state.config.room_environment_worker_binding =
                Some(crate::config::RoomEnvironmentWorkerBinding {
                    provisioned_slice_id: None,
                    home_kernel_id: home_state.config.daemon_id.clone(),
                    home_public_key: home_state.config.relay_public_key.clone(),
                    session_id: rooms[0].clone(),
                    slice_id: "slice-1".to_string(),
                });
        }
        let mut lifecycle = None;
        let worker = if daemon_lifecycle_worker {
            // The worker runs as a kernel does: its daemon lifecycle starts the relay connector and the
            // background work (row 497: the native codec probe). Its controller comes from the environment.
            let (started, router) = tokio::sync::oneshot::channel();
            let mut stop = receiver.clone();
            let app = DaemonApp::bootstrap(worker_state.config.clone()).unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            lifecycle = Some(tokio::spawn(async move {
                app.run_until(
                    Some(listener),
                    async move {
                        let _ = stop.changed().await;
                    },
                    move |router| {
                        let _ = started.send(Arc::clone(router));
                    },
                )
                .await
                .expect("the worker's daemon lifecycle ends cleanly");
            }));
            router.await.expect("the worker's daemon lifecycle starts")
        } else {
            let mut worker = CommandRouter::with_interactive_capacity(
                Arc::new(Mutex::new(
                    DaemonApp::bootstrap(worker_state.config.clone()).unwrap(),
                )),
                2,
            );
            if browser_controller {
                worker
                    .runtime_state
                    .set_browser_controller_process_store_for_test(controller::process_store(
                        &worker_state.root,
                    ));
            }
            Arc::new(worker)
        };
        let mut fixture = Self {
            _working_directory: working_directory,
            _home_persistence_environment: home_persistence_environment,
            home: Arc::clone(&home),
            worker: Arc::clone(&worker),
            rooms,
            shutdown,
            tasks,
            address,
            relay_addresses: relays.iter().map(|(_, address)| *address).collect(),
            private_relay,
            worktrees: Vec::new(),
            home_state,
            _worker_state: worker_state,
        };
        let state = home.app.lock().await.relay_client_state();
        if managed_slice_worker {
            fixture.tasks.push(tokio::spawn(
                crate::transport::relay_client::run_daemon_relay_connector_with_router_and_static_relay(
                    home,
                    state,
                    receiver.clone(),
                    format!("ws://{address}"),
                    HOME_TOKEN.to_string(),
                ),
            ));
        } else {
            fixture.tasks.push(tokio::spawn(
                crate::transport::relay_client::run_daemon_relay_connector_with_router(
                    home,
                    state,
                    receiver.clone(),
                ),
            ));
        }
        let state = worker.app.lock().await.relay_client_state();
        if let Some(lifecycle) = lifecycle {
            fixture.tasks.push(lifecycle);
        } else if managed_slice_worker {
            fixture.tasks.push(tokio::spawn(
                crate::transport::relay_client::run_daemon_relay_connector_with_router_and_static_relay(
                    worker,
                    state,
                    receiver.clone(),
                    format!("ws://{address}"),
                    slice_token,
                ),
            ));
        } else {
            fixture.tasks.push(tokio::spawn(
                crate::transport::relay_client::run_daemon_relay_connector_with_router(
                    worker,
                    state,
                    receiver.clone(),
                ),
            ));
        }
        timeout(Duration::from_secs(10), async {
            loop {
                let home_registered = if managed_slice_worker {
                    home_registry
                        .read()
                        .await
                        .daemon_in_realm("live-worker", "environment-home")
                        .is_some()
                } else {
                    home_registry
                        .read()
                        .await
                        .daemon("environment-home")
                        .is_some()
                };
                let registered = home_registered
                    && if managed_slice_worker {
                        worker_registry
                            .read()
                            .await
                            .daemon_in_realm("live-worker", &worker_kernel_id)
                            .is_some()
                    } else {
                        worker_registry
                            .read()
                            .await
                            .daemon(&worker_kernel_id)
                            .is_some()
                    };
                if registered {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("both kernels register with the real relay");
        fixture
    }

    fn worker_kernel_id(&self) -> String {
        self._worker_state.config.daemon_id.clone()
    }

    fn placement(&mut self) -> Value {
        let path = self
            .home_state
            .root
            .join(format!("leased-worktree-{}", self.worktrees.len()));
        self.worktrees.push(path.clone());
        json!({"target_directory":path,"from_ref":"HEAD"})
    }

    async fn create_slice(&self) {
        if self
            ._worker_state
            .config
            .managed_slice_relay_owner_public_key
            .is_none()
        {
            dispatch_json(
                &self.home,
                json!({"CreateSlice": {
                    "name":"desktop", "base":"clean", "display_mode":"headed",
                    "worker_kernel_ref":self.worker_kernel_id()
                }}),
            )
            .await
            .unwrap();
        }
        // The real worker is already running; only Docker provisioning is mocked.
        self.home
            .app
            .lock()
            .await
            .slices()
            .set_status(
                "desktop",
                SliceStatus::Running,
                crate::session::unix_epoch_ms(),
            )
            .unwrap();
        // Fixture discovery metadata: use this test's relay instead of Docker.
        self.home
            .app
            .lock()
            .await
            .slices()
            .set_relay_endpoint(
                "desktop",
                Some(crate::slice::SliceRelayEndpoint {
                    url: format!("ws://{}", self.address),
                    private: self.private_relay,
                }),
                1,
            )
            .unwrap();
        self.home
            .app
            .lock()
            .await
            .slices()
            .set_worker_presence(
                "desktop",
                Some(self._worker_state.config.daemon_id.clone()),
                Some(self._worker_state.config.host_machine_id.clone()),
                vec!["managed-dev-stub".to_string()],
                crate::session::unix_epoch_ms(),
            )
            .unwrap();
        if self.private_relay {
            let slice = self
                .home
                .runtime_state
                .resolve_slice("desktop")
                .expect("private-relay fixture slice");
            let relay_config = self
                .home_state
                .config
                .slice_relay_override(&slice)
                .expect("private slice relay config");
            self.home
                .runtime_state
                .ensure_slice_private_relay_home_connection(
                    &slice.id,
                    relay_config.relay_url.expect("private slice relay URL"),
                    relay_config.relay_token.expect("private slice relay token"),
                )
                .await
                .expect("home kernel joins the private slice relay");
        }
    }

    async fn stop(&mut self) {
        if self.private_relay {
            self.home
                .runtime_state
                .stop_slice_private_relay_home_connection("slice-1")
                .await;
        }
        let _ = self.shutdown.send(true);
        let mut failures = Vec::new();
        for mut task in self.tasks.drain(..) {
            match timeout(Duration::from_secs(5), &mut task).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failures.push(error.to_string()),
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    failures.push("fixture task did not stop".to_string());
                }
            }
        }
        assert!(failures.is_empty(), "fixture shutdown: {failures:?}");
        // Drain the owners before their state directories are removed. Stopping
        // relay tasks alone leaves deferred history and state writes in flight.
        self.home.shutdown_cleanup().await.expect("home shutdown");
        self.worker
            .shutdown_cleanup()
            .await
            .expect("worker shutdown");
        for address in &self.relay_addresses {
            drop(
                tokio::net::TcpListener::bind(address)
                    .await
                    .expect("relay port released"),
            );
        }
    }
}

struct HomePersistenceEnvironment {
    name: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl HomePersistenceEnvironment {
    fn set(name: &'static str, value: &std::ffi::OsStr) -> Self {
        let previous = std::env::var_os(name);
        std::env::set_var(name, value);
        Self { name, previous }
    }
}

impl Drop for HomePersistenceEnvironment {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.name, value),
            None => std::env::remove_var(self.name),
        }
    }
}

fn managed_slice_fixture_record(config: &DaemonConfig) -> crate::slice::SliceRecord {
    crate::slice::SliceStore::default()
        .create(
            "environment-home",
            &config.host_machine_id,
            crate::slice::CreateSliceInput {
                source_slice_ref: None,
                name: "desktop".into(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".into(),
                display_mode: crate::slice::SliceDisplayMode::Headed,
                display_backend: Default::default(),
                workspace_id: None,
                worktree_id: None,
                workspace_mount: None,
                development: None,
                worker_kernel_ref: None,
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                now_ms: 1,
            },
        )
        .expect("managed relay fixture creates a canonical slice record")
}

fn managed_slice_relay_auth(
    slice_token: &str,
    worker_kernel_id: &str,
    machine_id: &str,
    worker_public_key: &str,
) -> RelayAuthVerifier {
    const HOME_TOKEN: &str = "environment-worker-fixture";
    let claims = [
        (
            HOME_TOKEN,
            RelayTokenClaims {
                issuer: "live-worker-test".to_string(),
                subject: "environment-home".to_string(),
                subject_kind: RelaySubjectKind::Kernel,
                realm_id: "live-worker".to_string(),
                allowed_actions: vec![
                    RelayAction::DaemonRegister,
                    RelayAction::DaemonHeartbeat,
                    RelayAction::ClientMetadataRead,
                    RelayAction::PacketRoute,
                    RelayAction::PeerRequest,
                    RelayAction::PeerEvent,
                ],
                allowed_targets: None,
                issued_at_ms: 1,
                expires_at_ms: u64::MAX,
                token_id: HOME_TOKEN.to_string(),
                account_id: None,
                organization_id: None,
                user_id: None,
                device_id: None,
                machine_id: None,
                client_id: None,
                session_id: None,
                public_key_thumbprint: None,
                entitlements_version: None,
            },
        ),
        (
            slice_token,
            RelayTokenClaims {
                issuer: "live-worker-test".to_string(),
                subject: worker_kernel_id.to_string(),
                subject_kind: RelaySubjectKind::Kernel,
                realm_id: "live-worker".to_string(),
                allowed_actions: vec![
                    RelayAction::DaemonRegister,
                    RelayAction::DaemonHeartbeat,
                    RelayAction::PacketRoute,
                    RelayAction::PeerRequest,
                    RelayAction::PeerEvent,
                ],
                allowed_targets: Some(vec!["environment-home".to_string()]),
                issued_at_ms: 1,
                expires_at_ms: u64::MAX,
                token_id: slice_token.to_string(),
                account_id: None,
                organization_id: None,
                user_id: None,
                device_id: None,
                machine_id: Some(machine_id.to_string()),
                client_id: None,
                session_id: None,
                public_key_thumbprint: Some(
                    crate::runtime::terminal_pairings::public_key_thumbprint(worker_public_key),
                ),
                entitlements_version: None,
            },
        ),
    ]
    .into_iter()
    .map(|(token, claims)| (token.to_string(), claims))
    .collect();
    RelayAuthVerifier::ScopedToken(ScopedTokenVerifier::new(claims, Some(10)))
}

fn managed_slice_runtime_token(
    worker_kernel_id: &str,
    machine_id: &str,
    worker_public_key: &str,
) -> String {
    let payload = serde_json::json!({
        "sub": worker_kernel_id,
        "subject_kind": "kernel",
        "allowed_actions": [
            "daemon.register",
            "daemon.heartbeat",
            "packet.route",
            "peer.request",
            "peer.event",
        ],
        "allowed_targets": ["environment-home"],
        "machine_id": machine_id,
        "public_key_thumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(worker_public_key),
        "exp": crate::session::unix_epoch_ms() / 1_000 + 86_400,
    });
    format!(
        "test.{}.signature",
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            serde_json::to_vec(&payload).expect("managed slice token payload"),
        )
    )
}

impl Drop for LiveWorker {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        for task in &self.tasks {
            task.abort();
        }
        for worktree in self.worktrees.iter().filter(|path| path.exists()) {
            let result = std::process::Command::new("git")
                .args(["worktree", "remove", "--force"])
                .arg(worktree)
                .output()
                .expect("remove drill worktree");
            assert!(
                result.status.success(),
                "worktree cleanup: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}

#[test]
fn room_environment_worker_spawn_and_destroy_use_public_commands() {
    crate::test_support::isolated_env_test!();
    run_test(spawn_and_destroy_use_public_commands);
}

async fn spawn_and_destroy_use_public_commands() {
    let mut fixture = LiveWorker::start().await;
    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent": {
            "session_id":fixture.rooms[0], "provider":"managed-dev-stub", "model":"default",
            "kernel_ref":fixture.worker_kernel_id(), "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn a real leased agent through the home router and relay");
    let agent = &spawned["AgentSpawned"]["agent"];
    let agent_id = agent["id"].as_str().unwrap();
    let before = dispatch_json(
        &fixture.home,
        json!({"ListAgents":{"session_id":fixture.rooms[0]}}),
    )
    .await
    .unwrap();
    assert!(before["AgentsListed"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|agent| agent["id"] == agent_id));
    let destroyed = dispatch_json(
        &fixture.home,
        json!({"DestroyAgent": {
            "session_id":fixture.rooms[0], "agent_id":agent_id
        }}),
    )
    .await
    .expect("destroy the leased agent through the public command");
    let after = dispatch_json(
        &fixture.home,
        json!({"ListAgents":{"session_id":fixture.rooms[0]}}),
    )
    .await
    .unwrap();
    fixture.stop().await;
    assert_eq!(
        agent["remote_execution"]["worker_kernel_id"],
        "environment-worker"
    );
    assert_eq!(destroyed["AgentDestroyed"]["agent"]["id"], agent_id);
    assert!(after["AgentsListed"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .all(|agent| agent["id"] != agent_id));
}

#[test]
fn room_environment_worker_alias_attaches_agent_to_slice() {
    crate::test_support::isolated_env_test!();
    run_test(worker_alias_attaches_agent_to_slice);
}

async fn worker_alias_attaches_agent_to_slice() {
    let mut fixture = LiveWorker::start().await;
    fixture.create_slice().await;
    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent": {
            "session_id":fixture.rooms[0], "provider":"managed-dev-stub", "model":"default",
            "kernel_ref":fixture.worker_kernel_id(), "worktree_placement":placement
        }}),
    )
    .await
    .expect("spawn through a known slice worker alias");
    let agent_id = spawned["AgentSpawned"]["agent"]["id"].as_str().unwrap();
    let attached = dispatch_json(&fixture.home, json!({"GetSlice":{"slice_ref":"desktop"}}))
        .await
        .unwrap();
    let other_claim = dispatch_bind_room(&fixture.home, bind(&fixture.rooms[1], "desktop")).await;
    dispatch_json(
        &fixture.home,
        json!({"DestroyAgent": {
            "session_id":fixture.rooms[0], "agent_id":agent_id
        }}),
    )
    .await
    .expect("delete and detach the worker agent");
    let detached = dispatch_json(&fixture.home, json!({"GetSlice":{"slice_ref":"desktop"}}))
        .await
        .unwrap();
    fixture.stop().await;
    assert_eq!(
        attached["Slice"]["slice"]["agent_ids"],
        json!([agent_id]),
        "worker aliases must preserve the canonical slice attachment"
    );
    assert!(
        other_claim.is_err(),
        "a Room cannot claim a slice with another Room's agent"
    );
    let detached: crate::slice::SliceRecord =
        serde_json::from_value(detached["Slice"]["slice"].clone()).unwrap();
    assert!(
        detached.agent_ids.is_empty(),
        "deletion clears the slice's durable agent attachment"
    );
}

#[test]
fn room_environment_worker_batch_preserves_mixed_target_attachments() {
    crate::test_support::isolated_env_test!();
    run_test(batch_preserves_mixed_target_attachments);
}

async fn batch_preserves_mixed_target_attachments() {
    let mut fixture = LiveWorker::start().await;
    fixture.create_slice().await;
    let alias_placement = fixture.placement();
    let slice_placement = fixture.placement();
    let spawned = dispatch_json(&fixture.home, json!({"SpawnAgents":{
        "session_id":fixture.rooms[0], "agents":[
            {"provider":"managed-dev-stub", "model":"default"},
            {"provider":"managed-dev-stub", "model":"default", "kernel_ref":fixture.worker_kernel_id(), "worktree_placement":alias_placement},
            {"provider":"managed-dev-stub", "model":"default", "slice_ref":"desktop", "worktree_placement":slice_placement}
        ]
    }})).await.expect("mixed local, worker-alias and slice batch");
    let agents = spawned["AgentsSpawned"]["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 3);
    let attached = dispatch_json(&fixture.home, json!({"GetSlice":{"slice_ref":"desktop"}}))
        .await
        .unwrap();
    for agent in agents {
        dispatch_json(
            &fixture.home,
            json!({"DestroyAgent":{
                "session_id":fixture.rooms[0],"agent_id":agent["id"]
            }}),
        )
        .await
        .expect("remove each batch agent");
    }
    fixture.stop().await;
    assert!(
        agents[0]["remote_execution"].is_null(),
        "first batch target stays local"
    );
    assert_eq!(
        agents[1]["remote_execution"]["worker_kernel_id"],
        "environment-worker"
    );
    assert_eq!(
        agents[2]["remote_execution"]["worker_kernel_id"],
        "environment-worker"
    );
    assert_eq!(
        attached["Slice"]["slice"]["agent_ids"],
        json!([agents[1]["id"], agents[2]["id"]]),
        "mixed batch preserves target order and attaches both aliases of one slice"
    );
}

#[test]
fn room_environment_worker_cleanup_failure_preserves_agent_and_slice() {
    crate::test_support::isolated_env_test!();
    run_test(cleanup_failure_preserves_agent_and_slice);
}

async fn cleanup_failure_preserves_agent_and_slice() {
    let mut fixture = LiveWorker::start().await;
    fixture.create_slice().await;
    let placement = fixture.placement();
    let spawned = dispatch_json(
        &fixture.home,
        json!({"SpawnAgent":{
            "session_id":fixture.rooms[0], "provider":"managed-dev-stub", "model":"default",
            "kernel_ref":fixture.worker_kernel_id(), "worktree_placement":placement
        }}),
    )
    .await
    .unwrap();
    let agent_id = spawned["AgentSpawned"]["agent"]["id"].as_str().unwrap();
    // Cut transport before cleanup. The home cannot prove the worker stopped.
    fixture.stop().await;
    let error = dispatch_json(
        &fixture.home,
        json!({"DestroyAgent":{
            "session_id":fixture.rooms[0], "agent_id":agent_id
        }}),
    )
    .await
    .unwrap_err();
    let listed = dispatch_json(
        &fixture.home,
        json!({"ListAgents":{"session_id":fixture.rooms[0]}}),
    )
    .await
    .unwrap();
    let attached = dispatch_json(&fixture.home, json!({"GetSlice":{"slice_ref":"desktop"}}))
        .await
        .unwrap();
    assert!(
        listed["AgentsListed"]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|agent| agent["id"] == agent_id),
        "failed remote cleanup must not forget the home agent"
    );
    assert_eq!(attached["Slice"]["slice"]["agent_ids"], json!([agent_id]));
    assert!(
        std::error::Error::source(&error).is_some(),
        "cleanup diagnostics must retain the underlying failure: {error}"
    );
    let websocket_error = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(websocket_error.code, "local_transport_error");
    assert!(
        websocket_error.retryable,
        "WebSocket clients must retain the transport retry classification"
    );
    assert!(websocket_error.message.contains("agent retained"));
    let error = error.to_string();
    assert!(
        error.contains("agent retained") && error.contains("retry"),
        "failed cleanup must explain that the agent remains tracked and can be retried: {error}"
    );
}
