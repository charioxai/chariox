//! Device lock tests (Row 1013): PIN hashing, rate-limit backoff, persistence across restart,
//! logind/ScreenSaver/backlight observation, and kernel refusal of device-screen requests while locked.
use super::lock::LockController;
use super::test_bus::PrivateBus;
use super::test_services::properties_changed;
use super::*;
use crate::error::DaemonError;
use crate::local::{
    DeviceArea, DeviceCommand, DevicePin, DeviceRequest, DeviceResult, GetPersonInboxRequest,
    ListCredentialsRequest, ListSessionsRequest, LocalDaemonRequest, LocalDaemonResponse,
    LockCommand, RelayStatusRequest, SpawnAgentRequest, SubmitPromptRequest,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::runtime::router::CommandRouter;
use crate::test_support::TestTempDir;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use zbus::zvariant::{OwnedObjectPath, Value};

fn err_code(error: &DaemonError) -> &str {
    match error {
        DaemonError::MachineRequest { code, .. } => code.as_str(),
        other => crate::runtime::kernel_access::Refusal::of(other).code(),
    }
}

#[tokio::test]
async fn pin_lifecycle_backoff_persistence_and_redaction() {
    let temp = TestTempDir::new("device-lock-lifecycle");
    let state_path = temp.path().join("device-lock.json");
    let controller = LockController::new(state_path.clone());

    let initial = controller.snapshot();
    assert!(!initial.pin_configured);
    assert!(!initial.locked);
    assert!(!initial.chariox_locked);

    // Invalid PINs are rejected before hashing.
    for bad in ["", "123", "12ab", "1234567890123"] {
        let err = controller
            .run_command(
                LockCommand::SetPin {
                    current_pin: None,
                    new_pin: DevicePin::new(bad),
                },
                None,
                async { false },
            )
            .await
            .unwrap_err();
        assert_eq!(err_code(&err), "pin_invalid", "bad pin {bad:?}");
    }

    // Debug and sanitized_payload never leak PIN digits.
    let secret = DevicePin::new("842691");
    assert_eq!(format!("{secret:?}"), "DevicePin([REDACTED])");
    let req = LocalDaemonRequest::Device(DeviceRequest {
        command: DeviceCommand::Lock(LockCommand::SetPin {
            current_pin: Some(DevicePin::new("1111")),
            new_pin: DevicePin::new("842691"),
        }),
    });
    let caller = KernelCaller::for_source(&KernelCommandSource::LocalCli);
    let cmd = KernelCommand::from_local_request_with_caller(
        "redaction-check",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &req,
    );
    let payload_text = serde_json::to_string(&cmd.payload).unwrap();
    assert!(
        !payload_text.contains("842691") && !payload_text.contains("1111"),
        "PIN leaked into sanitized_payload: {payload_text}"
    );

    // Locking without a PIN or shell fails with lock_pin_required.
    let err = controller
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap_err();
    assert_eq!(err_code(&err), "lock_pin_required");

    // Set PIN, configure auto-lock, then lock.
    let configured = controller
        .run_command(
            LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("2580"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(configured.pin_configured);
    assert!(!configured.locked);
    assert_eq!(configured.auto_lock_secs, Some(300));

    // Disk file must hold a hash, never the raw PIN, with mode 0600.
    let saved = std::fs::read_to_string(&state_path).unwrap();
    assert!(!saved.contains("2580"), "raw PIN written to disk");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&state_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let auto_err = controller
        .run_command(LockCommand::SetAutoLock { seconds: Some(5) }, None, async {
            false
        })
        .await
        .unwrap_err();
    assert_eq!(err_code(&auto_err), "invalid_auto_lock_timeout");

    let updated = controller
        .run_command(
            LockCommand::SetAutoLock { seconds: Some(60) },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert_eq!(updated.auto_lock_secs, Some(60));

    let locked = controller
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap();
    assert!(locked.locked);
    assert!(locked.chariox_locked);

    // Restarting the controller preserves both the PIN and locked state.
    let restarted = LockController::new(state_path.clone());
    assert!(restarted.is_locked());
    assert!(restarted.is_pin_configured());
    assert_eq!(restarted.snapshot().auto_lock_secs, Some(60));

    // Two wrong PINs -> pin_incorrect; third triggers backoff -> pin_rate_limited.
    for attempt in 1..=2 {
        let err = restarted
            .run_command(
                LockCommand::Unlock {
                    pin: DevicePin::new("0000"),
                },
                None,
                async { false },
            )
            .await
            .unwrap_err();
        assert_eq!(err_code(&err), "pin_incorrect", "attempt {attempt}");
    }
    let third = restarted
        .run_command(
            LockCommand::Unlock {
                pin: DevicePin::new("0000"),
            },
            None,
            async { false },
        )
        .await
        .unwrap_err();
    assert_eq!(err_code(&third), "pin_rate_limited");
    let snap = restarted.snapshot();
    assert_eq!(snap.failed_attempts, 3);
    assert!(snap.retry_after_ms.is_some());

    // Even the right PIN is blocked during the backoff window.
    let blocked = restarted
        .run_command(
            LockCommand::Unlock {
                pin: DevicePin::new("2580"),
            },
            None,
            async { false },
        )
        .await
        .unwrap_err();
    assert_eq!(err_code(&blocked), "pin_rate_limited");

    // A fresh controller instance (simulating unlock after backoff expires) unlocks cleanly.
    let fresh = LockController::new(state_path.clone());
    let unlocked = fresh
        .run_command(
            LockCommand::Unlock {
                pin: DevicePin::new("2580"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(!unlocked.locked);
    assert_eq!(unlocked.failed_attempts, 0);

    // Changing PIN without current_pin is rejected.
    let missing = fresh
        .run_command(
            LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("9999"),
            },
            None,
            async { false },
        )
        .await
        .unwrap_err();
    assert_eq!(err_code(&missing), "current_pin_required");

    // Changing PIN with current_pin succeeds, then ClearPin removes it.
    fresh
        .run_command(
            LockCommand::SetPin {
                current_pin: Some(DevicePin::new("2580")),
                new_pin: DevicePin::new("9999"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    let cleared = fresh
        .run_command(
            LockCommand::ClearPin {
                current_pin: DevicePin::new("9999"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(!cleared.pin_configured);
    assert!(!cleared.locked);
}

#[cfg(target_os = "linux")]
mod linux_dbus {
    use super::*;

    struct MockLoginManager {
        uid: u32,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl MockLoginManager {
        fn list_sessions(&self) -> Vec<(String, u32, String, String, OwnedObjectPath)> {
            vec![(
                "121".into(),
                self.uid,
                "mobian".into(),
                "seat0".into(),
                OwnedObjectPath::try_from("/org/freedesktop/login1/session/_3121").unwrap(),
            )]
        }
    }

    struct MockLoginSession {
        locked_hint: Arc<AtomicBool>,
        lock_calls: Arc<AtomicU32>,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl MockLoginSession {
        #[zbus(property)]
        fn active(&self) -> bool {
            true
        }

        #[zbus(property)]
        fn class(&self) -> String {
            "user".into()
        }

        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.locked_hint.load(Ordering::SeqCst)
        }

        fn lock(&self) {
            self.lock_calls.fetch_add(1, Ordering::SeqCst);
            self.locked_hint.store(true, Ordering::SeqCst);
        }
    }

    struct MockScreenSaver {
        active: Arc<AtomicBool>,
        lock_calls: Arc<AtomicU32>,
    }

    #[zbus::interface(name = "org.gnome.ScreenSaver")]
    impl MockScreenSaver {
        fn get_active(&self) -> bool {
            self.active.load(Ordering::SeqCst)
        }

        fn lock(&self) {
            self.lock_calls.fetch_add(1, Ordering::SeqCst);
            self.active.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn observes_logind_screensaver_and_backlight_signals() {
        let temp = TestTempDir::new("device-lock-dbus");
        let system_bus = PrivateBus::start(temp.path(), "system");
        let session_bus = PrivateBus::start(temp.path(), "session");

        let backlight = temp.path().join("backlight").join("ae94000.dsi.0");
        std::fs::create_dir_all(&backlight).unwrap();
        std::fs::write(backlight.join("max_brightness"), "1023\n").unwrap();
        std::fs::write(backlight.join("brightness"), "120\n").unwrap();
        std::fs::write(backlight.join("bl_power"), "0\n").unwrap();

        let locked_hint = Arc::new(AtomicBool::new(false));
        let login_lock_calls = Arc::new(AtomicU32::new(0));
        let uid = unsafe { libc::geteuid() };
        let login_conn = system_bus.serve("org.freedesktop.login1").await;
        login_conn
            .object_server()
            .at("/org/freedesktop/login1", MockLoginManager { uid })
            .await
            .unwrap();
        login_conn
            .object_server()
            .at(
                "/org/freedesktop/login1/session/_3121",
                MockLoginSession {
                    locked_hint: Arc::clone(&locked_hint),
                    lock_calls: Arc::clone(&login_lock_calls),
                },
            )
            .await
            .unwrap();

        let screensaver_active = Arc::new(AtomicBool::new(false));
        let screensaver_lock_calls = Arc::new(AtomicU32::new(0));
        let ss_conn = session_bus.serve("org.gnome.ScreenSaver").await;
        ss_conn
            .object_server()
            .at(
                "/org/gnome/ScreenSaver",
                MockScreenSaver {
                    active: Arc::clone(&screensaver_active),
                    lock_calls: Arc::clone(&screensaver_lock_calls),
                },
            )
            .await
            .unwrap();

        let env = DeviceEnvironment {
            system_bus: BusAddress::At(system_bus.address.clone()),
            session_bus: BusAddress::At(session_bus.address.clone()),
            backlight_dir: temp.path().join("backlight"),
            ..DeviceEnvironment::without_buses(temp.path())
        };
        let services = DeviceServices::new(env);

        // Lock area reports Available when logind + backlight / ScreenSaver exist.
        let DeviceResult::Areas { areas } = services.handle(DeviceCommand::Areas).await.unwrap()
        else {
            panic!("expected areas");
        };
        let lock_area = areas
            .iter()
            .find(|entry| entry.area == DeviceArea::Lock)
            .expect("lock area listed");
        assert!(matches!(
            lock_area.availability,
            crate::local::DeviceAvailability::Available { .. }
        ));

        let mut watch = services.follow(Followed::Area(DeviceArea::Lock));

        // logind LockedHint turns true -> DeviceServices observes locked state.
        locked_hint.store(true, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            properties_changed(
                &login_conn,
                "/org/freedesktop/login1/session/_3121",
                "org.freedesktop.login1.Session",
                vec![("LockedHint", Value::from(true))],
            )
            .await;
            if tokio::time::timeout(Duration::from_millis(200), watch.changed())
                .await
                .is_ok()
                && services.is_locked()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "lock watch never observed logind LockedHint=true"
            );
        }
        let DeviceResult::Lock { lock } = services
            .handle(DeviceCommand::Lock(LockCommand::Status))
            .await
            .unwrap()
        else {
            panic!("expected lock state");
        };
        assert!(lock.locked);
        assert!(lock.shell_locked);
        assert!(!lock.screen_blanked);

        // Backlight blanks -> screen_blanked turns true.
        std::fs::write(backlight.join("bl_power"), "4\n").unwrap();
        let DeviceResult::Lock { lock } = services
            .handle(DeviceCommand::Lock(LockCommand::Status))
            .await
            .unwrap()
        else {
            panic!("expected lock state");
        };
        assert!(lock.screen_blanked);

        // Unlocking logind clears shell_locked; calling Lock without a PIN calls ScreenSaver.Lock.
        locked_hint.store(false, Ordering::SeqCst);
        let DeviceResult::Lock { lock } = services
            .handle(DeviceCommand::Lock(LockCommand::Status))
            .await
            .unwrap()
        else {
            panic!("expected lock state");
        };
        assert!(!lock.locked);

        let DeviceResult::Lock { lock } = services
            .handle(DeviceCommand::Lock(LockCommand::Lock))
            .await
            .unwrap()
        else {
            panic!("expected lock state");
        };
        assert!(lock.locked);
        assert!(lock.shell_locked);
        assert_eq!(screensaver_lock_calls.load(Ordering::SeqCst), 1);
    }
}

struct LockRouterHarness {
    router: Arc<CommandRouter>,
    _temp: TestTempDir,
    previous_home: Option<std::ffi::OsString>,
    _env_guard: crate::env_lock::EnvGuard,
}

impl LockRouterHarness {
    fn new() -> Self {
        let env_guard = crate::env_lock::lock();
        let temp = TestTempDir::new("device-lock-router");
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", temp.path().join("home"));
        let app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        ));
        Self {
            router,
            _temp: temp,
            previous_home,
            _env_guard: env_guard,
        }
    }

    async fn dispatch(
        &self,
        source: KernelCommandSource,
        caller: KernelCaller,
        same_computer: bool,
        request: LocalDaemonRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let mut command = KernelCommand::from_local_request_with_caller(
            format!("lock-test-{}", crate::session::unix_epoch_ms()),
            source,
            caller,
            None,
            None,
            &request,
        );
        command.same_computer = same_computer;
        self.router.dispatch(command, request).await
    }
}

impl Drop for LockRouterHarness {
    fn drop(&mut self) {
        match &self.previous_home {
            Some(prev) => std::env::set_var("CHARIOX_HOME", prev),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }
}

fn relay_caller(thumbprint: &str) -> KernelCaller {
    KernelCaller::for_relay_request(Some(chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "test".into(),
        subject: format!("client-{thumbprint}"),
        subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
        expires_at_ms: u64::MAX,
        token_id: None,
        user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
        public_key_thumbprint: Some(thumbprint.into()),
    }))
}

#[tokio::test]
async fn router_refuses_device_screen_while_locked_allows_remote_and_enforces_human_pin_boundary() {
    let harness = LockRouterHarness::new();
    let phone_thumbprint = "phone-screen-thumbprint-1";
    harness
        .router
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint(phone_thumbprint);

    let local_terminal = harness
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "phone-local")
        .await;
    let ws_dir = harness._temp.path().join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let ws_str = ws_dir.to_string_lossy().to_string();
    let created = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::CreateSession(
                serde_json::from_value(serde_json::json!({
                    "workspace_id": ws_str,
                    "worktree_id": ws_str,
                    "alias": "lock-test"
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    let session_id = match created {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_owned(),
        other => panic!("unexpected CreateSession response: {other:?}"),
    };
    let grant_id = harness
        .router
        .runtime_state()
        .insert_access_grant_for_test(&session_id);
    let phone_relay = relay_caller(phone_thumbprint);
    let laptop_relay = relay_caller("laptop-remote-thumbprint-2");
    let mut external_agent = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::ExternalAgent);
    external_agent.caller_id = grant_id;

    // External agents cannot SetPin, Unlock, or ClearPin (human-terminal-only).
    for forbidden in [
        LockCommand::SetPin {
            current_pin: None,
            new_pin: DevicePin::new("2580"),
        },
        LockCommand::Unlock {
            pin: DevicePin::new("2580"),
        },
        LockCommand::ClearPin {
            current_pin: DevicePin::new("2580"),
        },
    ] {
        let err = harness
            .dispatch(
                KernelCommandSource::LocalCli,
                external_agent.clone(),
                true,
                LocalDaemonRequest::Device(DeviceRequest {
                    command: DeviceCommand::Lock(forbidden),
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(err_code(&err), "kernel_access_human_only");
    }

    // Owner sets PIN and locks the phone.
    harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::SetPin {
                    current_pin: None,
                    new_pin: DevicePin::new("2580"),
                }),
            }),
        )
        .await
        .unwrap();
    harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Lock),
            }),
        )
        .await
        .unwrap();

    // While locked: both same_computer=true AND post-reload phone_relay (same_computer=false,
    // matched by persisted screen thumbprint) are refused data and agent inference requests.
    let blocked_requests = || {
        vec![
            LocalDaemonRequest::ListSessions(ListSessionsRequest),
            LocalDaemonRequest::ListCredentials(ListCredentialsRequest),
            LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest),
            LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                session_id: "room-1".into(),
                attachment_id: "att-1".into(),
                target_agent_id: None,
                prompt: "Read my private messages".into(),
                attachments: Vec::new(),
            }),
            LocalDaemonRequest::SpawnAgent(
                serde_json::from_value::<SpawnAgentRequest>(serde_json::json!({
                    "session_id": "room-1",
                    "alias": "helper",
                    "provider": "codex",
                    "initial_task": "summarize"
                }))
                .unwrap(),
            ),
        ]
    };

    for request in blocked_requests() {
        let err_local = harness
            .dispatch(
                KernelCommandSource::RelayClient,
                laptop_relay.clone(),
                true,
                request.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(err_code(&err_local), "device_locked");

        let err_reloaded = harness
            .dispatch(
                KernelCommandSource::RelayClient,
                phone_relay.clone(),
                false,
                request,
            )
            .await
            .unwrap_err();
        assert_eq!(err_code(&err_reloaded), "device_locked");
    }

    // Allowed while locked from the phone's own screen: Lock(Status) and RelayStatus.
    let phone_status = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Status),
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        phone_status,
        LocalDaemonResponse::Device {
            result: DeviceResult::Lock { ref lock }
        } if lock.locked && lock.enforced_for_client
    ));
    harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::RelayStatus(RelayStatusRequest),
        )
        .await
        .unwrap();

    // Remote owner client (different thumbprint, same_computer=false) is NOT blocked and sees
    // enforced_for_client=false so its own desktop does not render the phone's lock overlay.
    let laptop_status = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            laptop_relay.clone(),
            false,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Status),
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        laptop_status,
        LocalDaemonResponse::Device {
            result: DeviceResult::Lock { ref lock }
        } if lock.locked && !lock.enforced_for_client
    ));
    harness
        .dispatch(
            KernelCommandSource::RelayClient,
            laptop_relay.clone(),
            false,
            LocalDaemonRequest::ListSessions(ListSessionsRequest),
        )
        .await
        .unwrap();
    harness
        .dispatch(
            KernelCommandSource::RelayClient,
            laptop_relay.clone(),
            false,
            LocalDaemonRequest::ListCredentials(ListCredentialsRequest),
        )
        .await
        .unwrap();

    // External agent is allowed to read lock status and trigger Lock, but still cannot Unlock.
    harness
        .dispatch(
            KernelCommandSource::LocalCli,
            external_agent.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Status),
            }),
        )
        .await
        .unwrap();
    let agent_unlock = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            external_agent,
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Unlock {
                    pin: DevicePin::new("2580"),
                }),
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err_code(&agent_unlock), "kernel_access_human_only");

    // Unlocking with the correct PIN restores phone screen access.
    harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Unlock {
                    pin: DevicePin::new("2580"),
                }),
            }),
        )
        .await
        .unwrap();
    harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay,
            false,
            LocalDaemonRequest::ListSessions(ListSessionsRequest),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn set_auto_lock_notifies_policy_watchers_and_reconciles_armed_deadlines() {
    let dir = TestTempDir::new("chariox-lock-autolock-reconcile");
    let controller = LockController::new(dir.path().join("lock.json"));
    let mut policy_rx = controller.subscribe_policy_changes();

    controller
        .run_command(
            LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("2580"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    policy_rx
        .changed()
        .await
        .expect("SetPin notifies policy watcher");

    let blanked_since = tokio::time::Instant::now();
    let initial_deadline = crate::device::lock::reconcile_auto_lock_deadline(
        Some(blanked_since),
        controller.is_locked(),
        controller.auto_lock_secs(),
    );
    assert_eq!(
        initial_deadline,
        Some(blanked_since + std::time::Duration::from_secs(300)),
        "default 300s auto-lock arms from blanked_since"
    );

    // Shortening timeout notifies watchers and moves the armed deadline earlier.
    controller
        .run_command(
            LockCommand::SetAutoLock { seconds: Some(30) },
            None,
            async { false },
        )
        .await
        .unwrap();
    policy_rx
        .changed()
        .await
        .expect("SetAutoLock(Some(30)) notifies policy watcher");
    assert_eq!(
        crate::device::lock::reconcile_auto_lock_deadline(
            Some(blanked_since),
            controller.is_locked(),
            controller.auto_lock_secs()
        ),
        Some(blanked_since + std::time::Duration::from_secs(30))
    );

    // Disabling auto-lock notifies watchers and cancels the armed deadline.
    controller
        .run_command(LockCommand::SetAutoLock { seconds: None }, None, async {
            false
        })
        .await
        .unwrap();
    policy_rx
        .changed()
        .await
        .expect("SetAutoLock(None) notifies policy watcher");
    assert_eq!(
        crate::device::lock::reconcile_auto_lock_deadline(
            Some(blanked_since),
            controller.is_locked(),
            controller.auto_lock_secs()
        ),
        None,
        "disabling auto-lock cancels an already-armed deadline"
    );

    // Lock transitions notify lock-change subscribers so active subscriptions react immediately.
    let mut lock_rx = controller.subscribe_lock_changes();
    assert!(!*lock_rx.borrow());
    controller
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap();
    lock_rx.changed().await.expect("Lock notifies lock watcher");
    assert!(*lock_rx.borrow());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn power_key_short_press_tracking_and_kiosk_screen_state_file() {
    let dir = TestTempDir::new("chariox-lock-power");
    let controller = LockController::new(dir.path().join("device-lock.json"));

    assert!(crate::device::lock::linux::key_capabilities_has_power_key(
        "10000000000000 0",
        64
    ));
    assert!(!crate::device::lock::linux::key_capabilities_has_power_key(
        "0 0", 64
    ));
    assert!(crate::device::lock::linux::key_capabilities_has_power_key(
        "100000 0 0 0",
        32
    ));

    let timeval_len = std::mem::size_of::<libc::timeval>();
    let event_len = std::mem::size_of::<libc::input_event>();
    let mut press = vec![0u8; event_len];
    press[timeval_len..timeval_len + 2].copy_from_slice(&1u16.to_ne_bytes());
    press[timeval_len + 2..timeval_len + 4].copy_from_slice(&116u16.to_ne_bytes());
    press[timeval_len + 4..timeval_len + 8].copy_from_slice(&1i32.to_ne_bytes());
    assert_eq!(
        crate::device::lock::linux::parse_input_event_power_key(&press),
        Some(crate::device::lock::linux::PowerKeyEvent::Press)
    );

    let mut release = press.clone();
    release[timeval_len + 4..timeval_len + 8].copy_from_slice(&0i32.to_ne_bytes());
    assert_eq!(
        crate::device::lock::linux::parse_input_event_power_key(&release),
        Some(crate::device::lock::linux::PowerKeyEvent::Release)
    );

    let mut volume = press.clone();
    volume[timeval_len + 2..timeval_len + 4].copy_from_slice(&114u16.to_ne_bytes());
    assert_eq!(
        crate::device::lock::linux::parse_input_event_power_key(&volume),
        None
    );

    // Short press (< 1.5s) from an awake screen locks; long press (>= 1.5s) and
    // wake-from-blanked presses do not.
    let mut tracker = crate::device::lock::linux::PowerKeyTracker::default();
    let t0 = std::time::Instant::now();
    assert!(!tracker.on_event(crate::device::lock::linux::PowerKeyEvent::Press, t0, false));
    assert!(tracker.on_event(
        crate::device::lock::linux::PowerKeyEvent::Release,
        t0 + Duration::from_millis(180),
        false
    ));
    assert!(!tracker.on_event(
        crate::device::lock::linux::PowerKeyEvent::Press,
        t0 + Duration::from_secs(2),
        false
    ));
    assert!(!tracker.on_event(
        crate::device::lock::linux::PowerKeyEvent::Release,
        t0 + Duration::from_secs(4),
        false
    ));
    assert!(!tracker.on_event(
        crate::device::lock::linux::PowerKeyEvent::Press,
        t0 + Duration::from_secs(5),
        true
    ));
    assert!(!tracker.on_event(
        crate::device::lock::linux::PowerKeyEvent::Release,
        t0 + Duration::from_millis(5150),
        false
    ));

    // Kiosk screen state file (Row 1387): observes screen_blanked and ignores stale dead PIDs.
    let runtime_dir = dir.path().join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let screen_file = runtime_dir.join("chariox-kiosk-screen.json");
    assert!(!crate::device::lock::linux::read_kiosk_screen_blanked(
        Some(&runtime_dir)
    ));
    std::fs::write(&screen_file, r#"{"screen_blanked":true}"#).unwrap();
    assert!(crate::device::lock::linux::read_kiosk_screen_blanked(Some(
        &runtime_dir
    )));
    std::fs::write(
        &screen_file,
        format!(r#"{{"screen_blanked":true,"pid":{}}}"#, std::process::id()),
    )
    .unwrap();
    assert!(crate::device::lock::linux::read_kiosk_screen_blanked(Some(
        &runtime_dir
    )));
    std::fs::write(&screen_file, r#"{"screen_blanked":true,"pid":999999999}"#).unwrap();
    assert!(!crate::device::lock::linux::read_kiosk_screen_blanked(
        Some(&runtime_dir)
    ));
    std::fs::write(&screen_file, r#"{"screen_blanked":false}"#).unwrap();
    assert!(!crate::device::lock::linux::read_kiosk_screen_blanked(
        Some(&runtime_dir)
    ));

    // Without PIN, power/sleep lock is a no-op; with PIN, it locks and notifies subscribers.
    assert!(!controller.lock_from_power_or_sleep().await);
    controller
        .run_command(
            LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("2580"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    let mut lock_rx = controller.subscribe_lock_changes();
    assert!(controller.lock_from_power_or_sleep().await);
    assert!(controller.is_locked());
    lock_rx.changed().await.unwrap();
    assert!(*lock_rx.borrow());
    assert!(!controller.lock_from_power_or_sleep().await);
}
