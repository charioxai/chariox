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

    // Locking without a PIN succeeds (swipe-to-unlock mode), persists across restart, and unlocks
    // cleanly with an empty PIN.
    let pinless_locked = controller
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap();
    assert!(!pinless_locked.pin_configured);
    assert!(pinless_locked.locked);
    assert!(pinless_locked.chariox_locked);
    let pinless_restarted = LockController::new(state_path.clone());
    assert!(pinless_restarted.is_locked());
    assert!(!pinless_restarted.is_pin_configured());
    let pinless_unlocked = controller
        .run_command(
            LockCommand::Unlock {
                pin: DevicePin::new(""),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(!pinless_unlocked.locked);
    assert!(!pinless_unlocked.chariox_locked);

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
    // The phone locks by itself only when the person has chosen a time.
    assert_eq!(configured.auto_lock_secs, None);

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
        session_type: Arc<std::sync::Mutex<&'static str>>,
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

        #[zbus(property, name = "Type")]
        fn session_type(&self) -> String {
            (*self.session_type.lock().unwrap()).into()
        }

        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.locked_hint.load(Ordering::SeqCst)
        }

        fn lock(&self) {
            self.lock_calls.fetch_add(1, Ordering::SeqCst);
            // logind only passes the request on; the desktop sets the hint, and a text login has none.
            if *self.session_type.lock().unwrap() != "tty" {
                self.locked_hint.store(true, Ordering::SeqCst);
            }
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
                    session_type: Arc::new(std::sync::Mutex::new("wayland")),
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

    const SESSION: &str = "/org/freedesktop/login1/session/_3121";

    /// A whole kernel on a machine with a power button and a login on its first seat.
    struct Machine {
        harness: LockRouterHarness,
        logind: zbus::Connection,
        session_type: Arc<std::sync::Mutex<&'static str>>,
        power_button: std::fs::File,
        root: std::path::PathBuf,
        events: tokio::task::JoinHandle<()>,
        _bus: PrivateBus,
        _temp: TestTempDir,
    }

    impl Machine {
        /// `prepare` puts what the machine has in its directory before the kernel starts.
        async fn start(session_type: &'static str, prepare: impl FnOnce(&std::path::Path)) -> Self {
            use std::os::unix::ffi::OsStrExt as _;
            let temp = TestTempDir::new("device-lock-machine");
            let root = temp.path().to_path_buf();
            let bus = PrivateBus::start(&root, "system");

            let button = root.join("input-class/event3/device");
            std::fs::create_dir_all(button.join("capabilities")).unwrap();
            std::fs::write(button.join("name"), "Power Button\n").unwrap();
            std::fs::write(
                button.join("capabilities/key"),
                format!("{:x} 0\n", 1u64 << (116 - 64)),
            )
            .unwrap();
            std::fs::create_dir_all(root.join("input")).unwrap();
            std::fs::create_dir_all(root.join("runtime")).unwrap();
            let device = root.join("input/event3");
            let name = std::ffi::CString::new(device.as_os_str().as_bytes()).unwrap();
            // SAFETY: `name` is a valid C string for the whole call.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            // Open both ways, so that opening does not wait and the kernel never reads an end.
            let power_button = std::fs::File::options()
                .read(true)
                .write(true)
                .open(&device)
                .unwrap();

            let session_type = Arc::new(std::sync::Mutex::new(session_type));
            let logind = bus.serve("org.freedesktop.login1").await;
            let uid = unsafe { libc::geteuid() };
            let server = logind.object_server();
            server
                .at("/org/freedesktop/login1", MockLoginManager { uid })
                .await
                .unwrap();
            server
                .at(
                    SESSION,
                    MockLoginSession {
                        session_type: Arc::clone(&session_type),
                        locked_hint: Arc::default(),
                        lock_calls: Arc::default(),
                    },
                )
                .await
                .unwrap();

            prepare(&root);
            let harness = LockRouterHarness::on(DeviceEnvironment {
                system_bus: BusAddress::At(bus.address.clone()),
                backlight_dir: root.join("backlight"),
                drm_dir: root.join("drm"),
                input_class_dir: root.join("input-class"),
                input_dir: root.join("input"),
                runtime_dir: Some(root.join("runtime")),
                ..DeviceEnvironment::without_buses(&root)
            });
            let state = harness.router.runtime_state();
            let events = tokio::spawn(async move { state.run_device_events().await });
            Self {
                harness,
                logind,
                session_type,
                power_button,
                root,
                events,
                _bus: bus,
                _temp: temp,
            }
        }

        fn is_locked(&self) -> bool {
            self.harness
                .router
                .runtime_state()
                .device_services()
                .is_locked()
        }

        fn saved_lock(&self) -> bool {
            let saved = std::fs::read(self.root.join("device-lock.json")).unwrap();
            let saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
            saved["chariox_locked"].as_bool().unwrap()
        }

        /// A request of the machine itself, as its own command line sends it.
        async fn own_request(&self) -> Result<LocalDaemonResponse, DaemonError> {
            self.request(LocalDaemonRequest::ListSessions(ListSessionsRequest))
                .await
        }

        async fn request(
            &self,
            request: LocalDaemonRequest,
        ) -> Result<LocalDaemonResponse, DaemonError> {
            let caller = self
                .harness
                .router
                .local_terminal_caller(KernelCommandSource::LocalCli, "machine-itself")
                .await;
            self.harness
                .dispatch(KernelCommandSource::LocalCli, caller, true, request)
                .await
        }

        async fn lock_command(&self, command: LockCommand) {
            self.request(LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(command),
            }))
            .await
            .unwrap();
        }

        async fn unlock(&self) {
            let pin = DevicePin::new("");
            self.lock_command(LockCommand::Unlock { pin }).await;
            assert!(!self.is_locked());
        }

        async fn lock_with_pin(&self) {
            self.lock_command(LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("2580"),
            })
            .await;
            self.lock_command(LockCommand::Lock).await;
        }

        fn press_power(&self) {
            use std::io::Write as _;
            for value in [1i32, 0] {
                let mut event = vec![0u8; std::mem::size_of::<libc::timeval>()];
                event.extend(1u16.to_ne_bytes());
                event.extend(116u16.to_ne_bytes());
                event.extend(value.to_ne_bytes());
                (&self.power_button).write_all(&event).unwrap();
            }
        }

        async fn go_to_sleep(&self) {
            self.logind
                .emit_signal(
                    None::<&str>,
                    "/org/freedesktop/login1",
                    "org.freedesktop.login1.Manager",
                    "PrepareForSleep",
                    &true,
                )
                .await
                .unwrap();
        }

        async fn trigger(&self, by: &str) {
            match by {
                "power button" => self.press_power(),
                _ => self.go_to_sleep().await,
            }
        }

        async fn assert_stays_open(&self, what: &str) {
            for by in ["power button", "sleep"] {
                for _ in 0..15 {
                    self.trigger(by).await;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    assert!(!self.is_locked(), "{what} was locked by {by}");
                }
            }
            self.own_request().await.unwrap();
        }

        /// Triggers until the machine locks: the kernel may still be starting to listen.
        async fn assert_locks(&self, what: &str, by: &str) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while !self.is_locked() {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{what}: not locked by {by}"
                );
                self.trigger(by).await;
                // Wait past the 350 ms kiosk double-press window before retrying so a retry never
                // turns a single press into a double-press-to-talk (row 2429).
                let retry_at = tokio::time::Instant::now() + Duration::from_millis(450);
                while !self.is_locked() && tokio::time::Instant::now() < retry_at {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            self.events.abort();
        }
    }

    fn give_panel(root: &std::path::Path) {
        let panel = root.join("backlight/ae94000.dsi.0");
        std::fs::create_dir_all(&panel).unwrap();
        std::fs::write(panel.join("max_brightness"), "1023\n").unwrap();
        std::fs::write(panel.join("brightness"), "120\n").unwrap();
        std::fs::write(panel.join("bl_power"), "0\n").unwrap();
    }

    fn give_display_output(root: &std::path::Path) {
        let connector = root.join("drm/card0-HDMI-A-1");
        std::fs::create_dir_all(&connector).unwrap();
        std::fs::write(connector.join("status"), "connected\n").unwrap();
    }

    fn give_kiosk(root: &std::path::Path) {
        std::fs::write(
            root.join("runtime/chariox-kiosk-screen.json"),
            serde_json::json!({
                "screen_blanked": false, "pid": std::process::id(), "in_use": true, "uses": 1,
            })
            .to_string(),
        )
        .unwrap();
    }

    fn save_lock(root: &std::path::Path) {
        std::fs::write(
            root.join("device-lock.json"),
            r#"{"chariox_locked":true,"screen_thumbprints":[]}"#,
        )
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_1702_a_machine_without_a_screen_is_not_locked_by_its_power_button_or_sleep() {
        // A desktop that no monitor can show, as on some rented machines.
        let rented = Machine::start("x11", |_| {}).await;
        rented.assert_stays_open("a rented desktop").await;
        drop(rented);
        let server = Machine::start("tty", give_display_output).await;
        server.assert_stays_open("a server").await;

        // The same machine once a person logs in to a desktop on it.
        *server.session_type.lock().unwrap() = "wayland";
        properties_changed(
            &server.logind,
            SESSION,
            "org.freedesktop.login1.Session",
            vec![("Type", Value::from("wayland"))],
        )
        .await;
        for by in ["power button", "sleep"] {
            server.assert_locks("a desktop login", by).await;
            assert_eq!(
                err_code(&server.own_request().await.unwrap_err()),
                "device_locked"
            );
            server.unlock().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_1702_a_panel_or_a_kiosk_session_still_locks_by_power_button_and_sleep() {
        for (what, give) in [
            ("a panel", give_panel as fn(&std::path::Path)),
            ("a kiosk session", give_kiosk),
        ] {
            let phone = Machine::start("tty", give).await;
            for by in ["power button", "sleep"] {
                phone.assert_locks(what, by).await;
                phone.unlock().await;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_1702_a_saved_lock_nobody_can_open_is_released_at_the_start() {
        let server = Machine::start("tty", save_lock).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while server.is_locked() || server.saved_lock() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the server stayed locked"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        server.own_request().await.unwrap();
        drop(server);

        let phone = Machine::start("tty", |root| {
            give_panel(root);
            save_lock(root);
        })
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(phone.is_locked() && phone.saved_lock(), "a phone's lock");
        phone.unlock().await;
        phone.lock_with_pin().await;
        let locked = std::fs::read(phone.root.join("device-lock.json")).unwrap();
        drop(phone);

        // A PIN opens the lock from anywhere, so taking the screen away must not open it.
        let server = Machine::start("tty", |root| {
            std::fs::write(root.join("device-lock.json"), locked).unwrap();
        })
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(server.is_locked() && server.saved_lock(), "a PIN's lock");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row_1704_the_refusal_names_the_pin_only_when_one_is_set() {
        let phone = Machine::start("tty", give_panel).await;
        let refusal = || async {
            match phone.own_request().await.unwrap_err() {
                DaemonError::MachineRequest { code, message } if code == "device_locked" => message,
                other => panic!("{other:?}"),
            }
        };
        phone.lock_command(LockCommand::Lock).await;
        assert_eq!(
            refusal().await,
            "This device is locked. Swipe up on its screen to unlock."
        );
        phone.unlock().await;
        phone.lock_with_pin().await;
        assert_eq!(
            refusal().await,
            "This device is locked. Enter your PIN to unlock."
        );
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
        Self::build(None)
    }

    #[cfg(target_os = "linux")]
    fn on(machine: DeviceEnvironment) -> Self {
        Self::build(Some(DeviceServices::new(machine)))
    }

    fn build(device: Option<DeviceServices>) -> Self {
        let env_guard = crate::env_lock::lock();
        let temp = TestTempDir::new("device-lock-router");
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", temp.path().join("home"));
        let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
        if let Some(device) = device {
            app.device = Arc::new(device);
        }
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
    controller
        .run_command(
            LockCommand::SetAutoLock { seconds: Some(300) },
            None,
            async { false },
        )
        .await
        .unwrap();
    policy_rx
        .changed()
        .await
        .expect("SetAutoLock notifies policy watcher");

    let blanked_since = tokio::time::Instant::now();
    let initial_deadline = crate::device::lock::reconcile_auto_lock_deadline(
        Some(blanked_since),
        controller.is_locked(),
        controller.auto_lock_secs(),
    );
    assert_eq!(
        initial_deadline,
        Some(blanked_since + std::time::Duration::from_secs(300)),
        "a 300s auto-lock arms from blanked_since"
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

    // Power-key capability bitmask (KEY_POWER = 116 -> word 1 from right, bit 52 on 64-bit).
    assert!(crate::device::lock::linux::key_capabilities_has_power_key(
        "10000000000000 0",
        64
    ));
    assert!(!crate::device::lock::linux::key_capabilities_has_power_key(
        "0 0", 64
    ));
    // 32-bit word layout: 116 = 3 * 32 + 20 -> word 3 from right, bit 20 (0x100000).
    assert!(crate::device::lock::linux::key_capabilities_has_power_key(
        "100000 0 0 0",
        32
    ));

    // Raw Linux input_event parsing for KEY_POWER press (type=1, code=116, value=1).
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

    controller.set_own_screen(Some(true)).await;
    // Without PIN, power/sleep lock still locks immediately (swipe-to-unlock), notifies
    // subscribers, is idempotent while locked, and unlocks on empty PIN.
    let mut lock_rx = controller.subscribe_lock_changes();
    assert!(controller.lock_from_power_or_sleep().await);
    assert!(controller.is_locked());
    assert!(controller.locked_since_ms().is_some());
    lock_rx
        .changed()
        .await
        .expect("power/sleep lock without PIN notifies lock subscribers");
    assert!(*lock_rx.borrow());
    // Pressing power again while already locked is idempotent (returns false).
    assert!(!controller.lock_from_power_or_sleep().await);
    // Swipe-to-unlock (empty PIN) clears the PIN-less lock.
    let unlocked = controller
        .run_command(
            LockCommand::Unlock {
                pin: DevicePin::new(""),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(!unlocked.locked);
    lock_rx
        .changed()
        .await
        .expect("unlock without PIN notifies lock subscribers");
    assert!(!*lock_rx.borrow());

    // With PIN configured, power/sleep lock also locks and notifies subscribers.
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
    assert!(controller.lock_from_power_or_sleep().await);
    assert!(controller.is_locked());
    assert!(controller.locked_since_ms().is_some());
    lock_rx
        .changed()
        .await
        .expect("power/sleep lock with PIN notifies lock subscribers");
    assert!(*lock_rx.borrow());
    assert!(!controller.lock_from_power_or_sleep().await);
}

#[tokio::test]
async fn locked_phone_allows_emergency_calls_incoming_ring_and_privacy_safe_notifications() {
    let harness = LockRouterHarness::new();
    let owner = crate::session::DEFAULT_LOCAL_USER_ID.to_owned();
    let phone_thumbprint = "phone-screen-thumbprint-r1156";
    let phone_relay = relay_caller(phone_thumbprint);
    let local_terminal = harness
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "phone-local-r1156")
        .await;
    let ws_dir = harness._temp.path().join("ws-r1156");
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
                    "alias": "lock-r1156"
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
    let mut external_agent = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::ExternalAgent);
    external_agent.caller_id = grant_id;
    harness
        .router
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint(phone_thumbprint);

    // Set PIN and lock.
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

    // Non-emergency call placement and agent-handled calls remain refused while locked.
    for blocked_call in [
        crate::local::CallCommand::Place {
            number: "+15550100".into(),
            handler: crate::local::CallHandlerChoice::Person,
        },
        crate::local::CallCommand::Place {
            number: "112".into(),
            handler: crate::local::CallHandlerChoice::Agent {
                instruction: "emergency".into(),
            },
        },
        crate::local::CallCommand::History {
            before_ms: None,
            limit: 5,
        },
        crate::local::CallCommand::Delete {
            call_id: "call-1".into(),
        },
    ] {
        let err = harness
            .dispatch(
                KernelCommandSource::RelayClient,
                phone_relay.clone(),
                false,
                LocalDaemonRequest::Call(crate::local::CallRequest {
                    command: blocked_call,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(err_code(&err), "device_locked");
    }

    // Emergency call (112, handler=Person) passes the lock gate (it may fail downstream only if
    // no cellular modem is attached in this test harness, never with `device_locked`).
    let emergency_res = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::Call(crate::local::CallRequest {
                command: crate::local::CallCommand::Place {
                    number: "112".into(),
                    handler: crate::local::CallHandlerChoice::Person,
                },
            }),
        )
        .await;
    if let Err(err) = emergency_res {
        assert_ne!(
            err_code(&err),
            "device_locked",
            "emergency call 112 must pass authorize_device_lock"
        );
    }

    // Incoming call answer/decline/agent_answers interactions (without custom_reply) pass
    // authorize_device_lock; custom_reply and non-call interactions remain refused `device_locked`.
    for (interaction_id, choice_id, custom_reply, should_block) in [
        ("call-ring-test-1", "answer", None, false),
        ("call-ring-test-1", "decline", None, false),
        ("call-ring-test-1", "agent_answers", None, false),
        ("call-ring-test-1", "agent_answers", Some("secret"), true),
        ("call-ring-test-1", "answer", Some("secret"), true),
        ("perm-req-1", "approve", None, true),
    ] {
        let res = harness
            .dispatch(
                KernelCommandSource::RelayClient,
                phone_relay.clone(),
                false,
                LocalDaemonRequest::RespondToInteraction(
                    crate::local::RespondToInteractionRequest {
                        session_id: "kernel".into(),
                        interaction_id: interaction_id.into(),
                        choice_id: choice_id.into(),
                        custom_reply: custom_reply.map(str::to_owned),
                        passkey: None,
                        passkey_remember_minutes: None,
                    },
                ),
            )
            .await;
        if should_block {
            assert_eq!(err_code(&res.unwrap_err()), "device_locked");
        } else if let Err(err) = res {
            assert_ne!(err_code(&err), "device_locked");
        }
    }

    // Direct Call.Answer(Agent) while locked is allowed only with an empty instruction (so a locked
    // screen cannot inject custom agent instructions); non-empty instructions remain `device_locked`.
    for (instruction, should_block) in [("", false), ("   ", false), ("secret instruction", true)] {
        let res = harness
            .dispatch(
                KernelCommandSource::RelayClient,
                phone_relay.clone(),
                false,
                LocalDaemonRequest::Call(crate::local::CallRequest {
                    command: crate::local::CallCommand::Answer {
                        call_id: "call-lock-test-1".into(),
                        handler: crate::local::CallHandlerChoice::Agent {
                            instruction: instruction.into(),
                        },
                    },
                }),
            )
            .await;
        if should_block {
            assert_eq!(err_code(&res.unwrap_err()), "device_locked");
        } else if let Err(err) = res {
            assert_ne!(err_code(&err), "device_locked");
        }
    }

    // Store a private notice with secret text and verify LockState.notifications exposes only the
    // count (never the sender, title, or body) to the phone screen, and stays empty for agents.
    harness
        .router
        .runtime_state()
        .durable_state_store()
        .replace_person_notice(crate::durable_state::StoredNotice {
            card_id: "notice-secret-r1156".into(),
            owner_user_id: owner.clone(),
            session_id: String::new(),
            agent_id: "device:battery".into(),
            title: "SUPER_SECRET_TITLE_1156".into(),
            body: Some("SUPER_SECRET_BODY_1156".into()),
            link: None,
            priority: crate::local::PersonInboxPriority::High,
            created_at_ms: crate::session::unix_epoch_ms(),
            read: false,
            seen_at_ms: None,
            folded: 0,
        })
        .unwrap();

    let locked_status = harness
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
    let serialized = serde_json::to_string(&locked_status).unwrap();
    assert!(!serialized.contains("SUPER_SECRET_TITLE_1156"));
    assert!(!serialized.contains("SUPER_SECRET_BODY_1156"));
    let LocalDaemonResponse::Device {
        result: DeviceResult::Lock { lock },
    } = locked_status
    else {
        panic!("expected DeviceResult::Lock");
    };
    assert!(lock.locked && lock.enforced_for_client);
    assert!(
        lock.notifications.iter().any(|item| {
            item.kind == crate::local::LockNotificationKind::Notifications && item.count >= 1
        }),
        "expected privacy-safe Notifications count in {lock:?}"
    );

    // External agent gets lock status without owner inbox notification counts.
    let agent_status = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            external_agent,
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Status),
            }),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::Device {
        result: DeviceResult::Lock { lock: agent_lock },
    } = agent_status
    else {
        panic!("expected DeviceResult::Lock");
    };
    assert!(agent_lock.locked);
    assert!(agent_lock.notifications.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn direct_call_status_redacts_transcript_policy_and_call_agent_while_locked() {
    let harness = LockRouterHarness::new();
    let phone_relay = relay_caller("phone-call-redact-1156");
    harness
        .router
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint("phone-call-redact-1156");
    let local_terminal = harness
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "phone-call-redact-term")
        .await;

    let runtime_state = harness.router.runtime_state();
    let calls = runtime_state.calls();
    let custom_policy = crate::calls::CallPolicy {
        max_call_duration_secs: 90,
        ..crate::calls::CallPolicy::default()
    };
    calls.update_policy(custom_policy).unwrap();

    // Verify shared lock redaction scrubs transcript lines, policy, call_agent, and agent guidance
    // while preserving the active call record for person controls.
    let mut populated_status = crate::local::CallResult::Status {
        status: Box::new(crate::local::CallServiceStatus {
            modem: calls.modem_state(),
            policy: calls.policy(),
            policy_warning: Some("SECRET_POLICY_WARNING_1156".into()),
            call_agent: Some(crate::local::CallAgentStatus {
                provider: "codex".into(),
                model: "gpt-5".into(),
                account_id: None,
                name: "PrivateCallAgent".into(),
                state: crate::local::CallAgentState::Ready,
            }),
            open_calls: vec![crate::local::OpenCall {
                call: crate::local::CallSnapshot {
                    call_id: "call-redact-1156".into(),
                    direction: crate::local::CallDirection::Incoming,
                    number: Some("+15550199".into()),
                    contact_name: Some("Alex Rivera".into()),
                    state: crate::local::CallState::Active,
                    handler: crate::local::CallHandler::Agent {
                        session_id: "sess-redact-1156".into(),
                        agent_id: "agent-redact-1156".into(),
                        instruction: "SECRET_CALL_INSTRUCTION_1156".into(),
                    },
                    audio: crate::local::CallAudioRoute {
                        muted: false,
                        speaker: false,
                    },
                    audio_owner: Some(crate::local::CallAudioOwner::Agent),
                    started_at_ms: 1_797_260_000_000,
                    answered_at_ms: Some(1_797_260_002_000),
                    ended_at_ms: None,
                    audit: crate::local::CallAudit {
                        handler_chosen_by: None,
                        ended_by: None,
                        instruction: Some("SECRET_AUDIT_INSTRUCTION_1156".into()),
                        voice_mode: crate::local::CallVoiceMode::Cascade,
                        voice_services: Vec::new(),
                        disclosure_played: true,
                        tools_used: vec!["secret_tool".into()],
                        summary: Some("SECRET_SUMMARY_1156".into()),
                        audio_kept: false,
                        guidance: vec!["SECRET_GUIDANCE_1156".into()],
                        voice_fallback: None,
                        voice_timing: None,
                        system_prompt_version: None,
                    },
                    agent_unavailable: None,
                    text_locked: None,
                },
                lines: vec![crate::local::CallTranscriptLine {
                    seq: 1,
                    at_ms: 1_797_260_003_000,
                    speaker: crate::local::CallTranscriptSpeaker::Caller,
                    text: "SECRET_TRANSCRIPT_LINE_1156".into(),
                    is_final: true,
                }],
            }],
            deleted_calls: 0,
            texts_locked: false,
            missed_count: 0,
            default_system_prompt: None,
        }),
    };
    crate::runtime::router::priority_dispatch::redact_call_result_for_lock(&mut populated_status);
    let redacted_json = serde_json::to_string(&populated_status).unwrap();
    for secret in [
        "SECRET_TRANSCRIPT_LINE_1156",
        "SECRET_POLICY_WARNING_1156",
        "PrivateCallAgent",
        "gpt-5",
        "SECRET_CALL_INSTRUCTION_1156",
        "SECRET_AUDIT_INSTRUCTION_1156",
        "SECRET_SUMMARY_1156",
        "SECRET_GUIDANCE_1156",
    ] {
        assert!(!redacted_json.contains(secret), "leaked {secret}");
    }
    let crate::local::CallResult::Status { status } = populated_status else {
        panic!("expected CallResult::Status");
    };
    assert_eq!(status.policy, crate::calls::CallPolicy::default());
    assert!(status.policy_warning.is_none());
    let shown_while_locked = |state| crate::local::CallAgentStatus {
        provider: "hidden".into(),
        model: "hidden".into(),
        account_id: None,
        name: String::new(),
        state,
    };
    assert_eq!(
        status.call_agent,
        Some(shown_while_locked(crate::local::CallAgentState::Ready)),
        "the locked phone knows whether its button works, and nothing else of the agent"
    );
    assert_eq!(status.open_calls.len(), 1);
    assert!(status.open_calls[0].lines.is_empty());

    // Lock the real router and assert direct CallCommand::Status from the locked device screen
    // redacts the non-default policy, then restores it once unlocked.
    for cmd in [
        LockCommand::SetPin {
            current_pin: None,
            new_pin: DevicePin::new("2580"),
        },
        LockCommand::Lock,
    ] {
        harness
            .dispatch(
                KernelCommandSource::LocalCli,
                local_terminal.clone(),
                true,
                LocalDaemonRequest::Device(DeviceRequest {
                    command: DeviceCommand::Lock(cmd),
                }),
            )
            .await
            .unwrap();
    }

    let locked_resp = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::Call(crate::local::CallRequest {
                command: crate::local::CallCommand::Status,
            }),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::Call {
        result: crate::local::CallResult::Status { status: locked_st },
    } = locked_resp
    else {
        panic!("expected CallResult::Status");
    };
    assert_eq!(locked_st.policy, crate::calls::CallPolicy::default());
    if let Some(agent) = locked_st.call_agent {
        if let crate::local::CallAgentState::Unavailable { reason, remedy } = &agent.state {
            assert_eq!(
                reason,
                "Unlock the phone to see why your agent can’t take over."
            );
            assert_eq!(*remedy, None);
        }
        assert_eq!(agent, shown_while_locked(agent.state.clone()));
    }
    assert!(locked_st.policy_warning.is_none());

    harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Unlock {
                    pin: DevicePin::new("2580"),
                }),
            }),
        )
        .await
        .unwrap();
    let unlocked_resp = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay,
            false,
            LocalDaemonRequest::Call(crate::local::CallRequest {
                command: crate::local::CallCommand::Status,
            }),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::Call {
        result: crate::local::CallResult::Status {
            status: unlocked_st,
        },
    } = unlocked_resp
    else {
        panic!("expected CallResult::Status");
    };
    assert_eq!(unlocked_st.policy.max_call_duration_secs, 90);
}

#[tokio::test(flavor = "current_thread")]
async fn pin_length_tracks_configured_length_and_clears_on_clear_pin() {
    let temp = TestTempDir::new("device-lock-pin-len");
    let controller = LockController::new(temp.path().join("lock.json"));
    assert_eq!(controller.snapshot().pin_length, None);

    let s4 = controller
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
    assert_eq!(s4.pin_length, Some(4));

    let s6 = controller
        .run_command(
            LockCommand::SetPin {
                current_pin: Some(DevicePin::new("2580")),
                new_pin: DevicePin::new("258099"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert_eq!(s6.pin_length, Some(6));

    let cleared = controller
        .run_command(
            LockCommand::ClearPin {
                current_pin: DevicePin::new("258099"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert_eq!(cleared.pin_length, None);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[test]
fn discover_power_key_devices_matches_pm8941_pwrkey_by_name_and_capability_bit() {
    let temp = TestTempDir::new("device-lock-discover-pwrkey");
    let sys_input = temp.path().join("sys-input");
    let dev_input = temp.path().join("dev-input");
    std::fs::create_dir_all(&dev_input).unwrap();

    // event0: matched by pm8941_pwrkey name even without a readable capabilities/key file
    std::fs::create_dir_all(sys_input.join("event0/device")).unwrap();
    std::fs::write(sys_input.join("event0/device/name"), "pm8941_pwrkey\n").unwrap();
    std::fs::write(dev_input.join("event0"), b"").unwrap();

    // event1: matched by KEY_POWER (bit 116) capability mask
    std::fs::create_dir_all(sys_input.join("event1/device/capabilities")).unwrap();
    std::fs::write(sys_input.join("event1/device/name"), "gpio-keys\n").unwrap();
    std::fs::write(
        sys_input.join("event1/device/capabilities/key"),
        "10000000000000 0\n",
    )
    .unwrap();
    std::fs::write(dev_input.join("event1"), b"").unwrap();

    // event2: unrelated touchscreen without KEY_POWER must not be returned
    std::fs::create_dir_all(sys_input.join("event2/device/capabilities")).unwrap();
    std::fs::write(sys_input.join("event2/device/name"), "s3320-touch\n").unwrap();
    std::fs::write(sys_input.join("event2/device/capabilities/key"), "0 0\n").unwrap();
    std::fs::write(dev_input.join("event2"), b"").unwrap();

    let found = crate::device::lock::linux::discover_power_key_devices_in(&sys_input, &dev_input);
    assert_eq!(
        found,
        vec![dev_input.join("event0"), dev_input.join("event1")]
    );
}

#[tokio::test]
async fn pinless_lock_engages_via_router_and_autolock_and_unlocks_with_empty_pin() {
    // 1. Auto-lock arms and engages even without a PIN configured.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    {
        let dir = TestTempDir::new("chariox-lock-pinless-autolock");
        let controller = LockController::new(dir.path().join("lock.json"));
        controller
            .run_command(
                LockCommand::SetAutoLock { seconds: Some(300) },
                None,
                async { false },
            )
            .await
            .unwrap();
        assert!(!controller.is_pin_configured());
        assert_eq!(controller.auto_lock_secs(), Some(300));
        controller.set_shell_observation(Some(false), Some(true));
        assert!(controller.lock_from_auto_timer().await);
        assert!(controller.is_locked());
        let unlocked = controller
            .run_command(
                LockCommand::Unlock {
                    pin: DevicePin::new(""),
                },
                None,
                async { false },
            )
            .await
            .unwrap();
        assert!(!unlocked.locked);
    }

    // 2. Full router check: Lock without PIN blocks device screen, blocks external-agent unlock,
    //    allows remote owner, and unlocks via human empty-PIN Unlock.
    let harness = LockRouterHarness::new();
    let phone_thumbprint = "phone-screen-pinless-r1431";
    harness
        .router
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint(phone_thumbprint);
    let local_terminal = harness
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "phone-local-pinless")
        .await;
    let ws_dir = harness._temp.path().join("ws-pinless");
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
                    "alias": "lock-pinless"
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
    let laptop_relay = relay_caller("laptop-remote-pinless-r1431");
    let mut external_agent = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::ExternalAgent);
    external_agent.caller_id = grant_id;

    // Lock without configuring a PIN.
    let locked_resp = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal,
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Lock),
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        locked_resp,
        LocalDaemonResponse::Device {
            result: DeviceResult::Lock { ref lock }
        } if lock.locked && lock.chariox_locked && !lock.pin_configured
    ));

    // Device screen requests are refused while locked; remote owner still succeeds.
    let refused = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::ListSessions(ListSessionsRequest),
        )
        .await
        .unwrap_err();
    assert_eq!(err_code(&refused), "device_locked");
    harness
        .dispatch(
            KernelCommandSource::RelayClient,
            laptop_relay,
            false,
            LocalDaemonRequest::ListSessions(ListSessionsRequest),
        )
        .await
        .unwrap();

    // External agents still cannot unlock even when no PIN is set.
    let agent_err = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            external_agent,
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Unlock {
                    pin: DevicePin::new(""),
                }),
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(err_code(&agent_err), "kernel_access_human_only");

    // Human swipe-to-unlock sends Unlock { pin: "" } and restores phone screen access.
    let unlocked_resp = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            phone_relay.clone(),
            false,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Unlock {
                    pin: DevicePin::new(""),
                }),
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        unlocked_resp,
        LocalDaemonResponse::Device {
            result: DeviceResult::Lock { ref lock }
        } if !lock.locked && !lock.chariox_locked && !lock.pin_configured
    ));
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

/// A phone whose kiosk session says through its file whether the screen is in use (row 1524). Time moves by hand.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
struct KioskPhone {
    services: Arc<DeviceServices>,
    _watch: PanelWatch,
    screen_file: std::path::PathBuf,
    state_file: std::path::PathBuf,
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl KioskPhone {
    async fn start(dir: &std::path::Path, auto_lock_secs: u64) -> Self {
        let environment = DeviceEnvironment {
            runtime_dir: Some(dir.to_path_buf()),
            ..DeviceEnvironment::without_buses(dir)
        };
        let state_file = environment.lock_state_path.clone();
        let services = Arc::new(DeviceServices::new(environment));
        services
            .handle(DeviceCommand::Lock(LockCommand::SetAutoLock {
                seconds: Some(auto_lock_secs),
            }))
            .await
            .unwrap();
        let watch = services.follow(Followed::Area(DeviceArea::Lock));
        Self {
            services,
            _watch: watch,
            screen_file: dir.join("chariox-kiosk-screen.json"),
            state_file,
        }
    }

    /// What `kiosk_screen.py` writes, put in place in one step as it does.
    async fn kiosk_says(&self, state: serde_json::Value) {
        let next = self.screen_file.with_extension("next");
        std::fs::write(&next, state.to_string()).unwrap();
        std::fs::rename(&next, &self.screen_file).unwrap();
        self.settle().await;
    }

    async fn screen_in_use(&self, in_use: bool, uses: u64) {
        self.kiosk_says(serde_json::json!({
            "screen_blanked": false, "pid": std::process::id(), "in_use": in_use, "uses": uses,
        }))
        .await;
    }

    /// Real time for the kernel to take in a changed file, an ended process or a passed deadline.
    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    async fn pass(&self, secs: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(secs)).await;
        tokio::time::resume();
        self.settle().await;
    }

    async fn unlock(&self) {
        let pin = DevicePin::new("");
        self.services
            .handle(DeviceCommand::Lock(LockCommand::Unlock { pin }))
            .await
            .unwrap();
        self.settle().await;
        assert!(!self.services.is_locked());
    }

    /// Makes the next write of the lock state wait, like a busy disk, until `SlowSave::finish`.
    fn slow_save(&self) -> SlowSave {
        let part = self
            .state_file
            .with_extension(format!("json.tmp.{}", std::process::id()));
        let name = std::ffi::CString::new(part.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `name` is a path that ends with a zero byte. Opening a pipe to write waits for a reader.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        SlowSave(part)
    }

    fn saved_as_locked(&self) -> bool {
        let saved = std::fs::read(&self.state_file).unwrap();
        serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["chariox_locked"] == true
    }

    /// Unlocks while an earlier write still waits; the answer comes once the state is written.
    async fn unlock_during_a_save(&self) -> tokio::task::JoinHandle<Result<(), DaemonError>> {
        let services = Arc::clone(&self.services);
        let unlock = tokio::spawn(async move {
            let pin = DevicePin::new("");
            services
                .handle(DeviceCommand::Lock(LockCommand::Unlock { pin }))
                .await
                .map(drop)
        });
        self.settle().await;
        assert!(!self.services.is_locked(), "unlocked before it is saved");
        unlock
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
struct SlowSave(std::path::PathBuf);

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl SlowSave {
    async fn finish(self) {
        let part = self.0.clone();
        tokio::task::spawn_blocking(move || std::fs::read(part).unwrap())
            .await
            .unwrap();
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
impl Drop for SlowSave {
    /// A test that fails while the write waits must end: opened both ways, the pipe has a reader from now on.
    fn drop(&mut self) {
        let mut open = std::fs::OpenOptions::new();
        if let Ok(pipe) = open.read(true).write(true).open(&self.0) {
            std::mem::forget(pipe);
        }
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_a_double_press_reaches_the_machine_and_is_taken_back() {
    let temp = TestTempDir::new("device-lock-talk-press");
    let phone = KioskPhone::start(temp.path(), 60).await;
    let mut presses = phone.services.subscribe_talk_press();
    let kiosk = |pressed: Option<u64>, pid: u32| {
        serde_json::json!({ "screen_blanked": false, "pid": pid, "in_use": true, "uses": 1,
            "talk_pressed_ms": pressed })
    };
    let own = std::process::id();
    phone.kiosk_says(kiosk(None, own)).await;
    assert_eq!(*presses.borrow_and_update(), None);

    let next = phone.screen_file.with_extension("next");
    std::fs::write(&next, kiosk(Some(1234), own).to_string()).unwrap();
    let started = std::time::Instant::now();
    std::fs::rename(&next, &phone.screen_file).unwrap();
    presses.changed().await.unwrap();
    assert_eq!(*presses.borrow_and_update(), Some(1234));
    assert!(started.elapsed() < Duration::from_millis(100));

    phone.kiosk_says(kiosk(None, own)).await;
    assert_eq!(*presses.borrow_and_update(), None);
    // A press left behind by a kiosk session that ended is none.
    phone.kiosk_says(kiosk(Some(5678), 0)).await;
    assert_eq!(*presses.borrow_and_update(), None);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_talking_while_locked_is_off_until_the_person_says_yes() {
    let temp = TestTempDir::new("device-lock-talk-setting");
    let path = temp.path().join("lock.json");
    let set = async |lock: &LockController, on: bool| {
        lock.run_command(LockCommand::SetTalkWhileLocked { on }, None, async {
            false
        })
        .await
        .unwrap()
    };
    let lock = LockController::new(path.clone());
    assert!(!lock.talks_while_locked());
    assert_eq!(lock.snapshot().talk_while_locked, None, "not asked yet");
    assert_eq!(set(&lock, true).await.talk_while_locked, Some(true));
    let restarted = LockController::new(path.clone());
    assert!(restarted.talks_while_locked(), "it is kept");
    set(&restarted, false).await;
    assert!(!restarted.talks_while_locked());
    assert_eq!(
        LockController::new(path).snapshot().talk_while_locked,
        Some(false),
        "asked, and answered with no"
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_hey_phone_while_locked_defaults_off_persists_and_surfaces_pause_status() {
    let temp = TestTempDir::new("device-lock-hey-phone-setting");
    let path = temp.path().join("lock.json");
    let set = async |lock: &LockController, on: bool| {
        lock.run_command(LockCommand::SetHeyPhoneWhileLocked { on }, None, async {
            false
        })
        .await
        .unwrap()
    };
    let lock = LockController::new(path.clone());
    assert!(!lock.hey_phone_while_locked());
    assert_eq!(lock.snapshot().hey_phone_while_locked, None);
    assert_eq!(lock.snapshot().hey_phone_status, None);

    assert_eq!(set(&lock, true).await.hey_phone_while_locked, Some(true));
    assert!(lock.hey_phone_while_locked());
    assert!(lock.set_hey_phone_status(Some("Paused: mic disconnected".into())));
    assert_eq!(
        lock.snapshot().hey_phone_status.as_deref(),
        Some("Paused: mic disconnected")
    );

    let restarted = LockController::new(path.clone());
    assert!(
        restarted.hey_phone_while_locked(),
        "persisted across restart"
    );
    assert_eq!(
        restarted.snapshot().hey_phone_status,
        None,
        "runtime pause reason is not persisted across restart"
    );

    set(&restarted, false).await;
    assert!(!restarted.hey_phone_while_locked());
    assert_eq!(
        LockController::new(path).snapshot().hey_phone_while_locked,
        Some(false)
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_the_speech_models_stay_only_for_who_talks_to_the_locked_phone() {
    use crate::local::{LockTalk, LockTalkState};
    use crate::speech_rest::Rest;
    let temp = TestTempDir::new("device-speech-rest");
    let device = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));
    device.note_battery_low(true);
    assert_eq!(device.speech_rest(true), Rest::Soon, "not turned on");
    device
        .lock
        .run_command(LockCommand::SetTalkWhileLocked { on: true }, None, async {
            false
        })
        .await
        .unwrap();
    assert_eq!(
        device.speech_rest(false),
        Rest::AtOnce,
        "the battery is low"
    );
    assert_eq!(device.speech_rest(true), Rest::InUse, "a call");
    for (state, rest) in [
        (LockTalkState::Listening, Rest::InUse),
        (LockTalkState::Answering, Rest::InUse),
        (LockTalkState::Answered, Rest::AtOnce),
    ] {
        device.show_talk(Some(LockTalk::new(state)));
        assert_eq!(device.speech_rest(false), rest, "{state:?}");
    }
    device.note_battery_low(false);
    // The computer that runs this test may be short of memory or hot itself.
    let hot = super::hottest_celsius().is_some_and(|celsius| celsius > 65.0);
    if !hot && !crate::speech_rest::memory_is_short() {
        assert_eq!(device.speech_rest(false), Rest::Kept);
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_a_tap_makes_the_phone_listen_and_a_tap_or_a_dark_screen_ends_it() {
    let temp = TestTempDir::new("device-lock-talk-tap");
    let phone = KioskPhone::start(temp.path(), 60).await;
    let presses = phone.services.subscribe_talk_press();
    let kiosk = |dark: bool, uses: u64| serde_json::json!({ "screen_blanked": dark, "pid": std::process::id(), "in_use": !dark, "uses": uses });
    let tap = async |on: bool| {
        phone
            .services
            .handle(DeviceCommand::Lock(LockCommand::Talk { on }))
            .await
            .unwrap();
    };
    phone.kiosk_says(kiosk(false, 1)).await;
    tap(true).await;
    let pressed = presses.borrow().expect("a tap counts as a press");
    assert!(crate::device_interface::since_boot_ms().unwrap() - pressed < 2_000);

    // The key handler knows nothing of the tap: what else it writes does not end the listening.
    phone.kiosk_says(kiosk(false, 2)).await;
    assert_eq!(*presses.borrow(), Some(pressed));
    tap(false).await;
    assert_eq!(*presses.borrow(), None);

    tap(true).await;
    phone.kiosk_says(kiosk(true, 2)).await;
    assert_eq!(
        *presses.borrow(),
        None,
        "one press of the power key makes it dark"
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1409_hey_phone_power_key_blank_stops_recording_without_affecting_ordinary_blank() {
    use crate::local::{LockTalk, LockTalkState};

    let temp = TestTempDir::new("device-lock-hey-phone-power-blank");
    let phone = KioskPhone::start(temp.path(), 60).await;
    let presses = phone.services.subscribe_talk_press();
    let mut talk_stops = phone.services.subscribe_talk_stop();
    let kiosk = |dark: bool, uses: u64| {
        serde_json::json!({
            "screen_blanked": dark,
            "pid": std::process::id(),
            "in_use": !dark,
            "uses": uses,
        })
    };

    // Start dark, then wake the screen as when "Hey phone" wakes the locked phone.
    phone.kiosk_says(kiosk(true, 1)).await;
    phone.kiosk_says(kiosk(false, 2)).await;
    assert_eq!(*presses.borrow(), None);
    let _ = *talk_stops.borrow_and_update();

    // Ordinary going dark with no active talk must neither fire talk_stop nor trip the lock grace.
    phone.kiosk_says(kiosk(true, 2)).await;
    assert!(
        !talk_stops.has_changed().unwrap(),
        "ordinary going dark must not fire talk_stop"
    );
    assert!(
        !phone
            .services
            .lock
            .talk_active_or_just_ended(Duration::from_secs(2)),
        "ordinary going dark must not suppress ordinary power-key locking"
    );

    // "Hey phone" wakes the phone and starts recording with talk_press still None.
    phone.kiosk_says(kiosk(false, 3)).await;
    phone
        .services
        .show_talk(Some(LockTalk::new(LockTalkState::Listening)));
    assert_eq!(*presses.borrow(), None);
    let _ = *talk_stops.borrow_and_update();

    // Pressing power once blanks the screen and must fire talk_stop so recording stops and nothing is sent.
    phone.kiosk_says(kiosk(true, 3)).await;
    assert!(
        talk_stops.has_changed().unwrap(),
        "power-key blank during Hey phone Listening must fire talk_stop even when talk_press is None"
    );

    // Same while transcribing (Understanding) before the request is sent to the agent.
    phone.kiosk_says(kiosk(false, 4)).await;
    phone
        .services
        .show_talk(Some(LockTalk::new(LockTalkState::Understanding)));
    let _ = *talk_stops.borrow_and_update();
    phone.kiosk_says(kiosk(true, 4)).await;
    assert!(
        talk_stops.has_changed().unwrap(),
        "power-key blank during Hey phone Understanding must fire talk_stop"
    );

    // Going dark in Thinking or Answering (e.g. idle screen blank during a slow agent turn or
    // spoken reply) must fire NO stop.
    for state in [LockTalkState::Thinking, LockTalkState::Answering] {
        phone.kiosk_says(kiosk(false, 5)).await;
        phone.services.show_talk(Some(LockTalk::new(state)));
        let _ = *talk_stops.borrow_and_update();
        phone.kiosk_says(kiosk(true, 5)).await;
        assert!(
            !talk_stops.has_changed().unwrap(),
            "going dark in {state:?} must not fire talk_stop"
        );
    }

    // A finished card (Answered) sitting on the lock screen until timeout is ordinary going dark.
    phone.kiosk_says(kiosk(false, 6)).await;
    phone
        .services
        .show_talk(Some(LockTalk::new(LockTalkState::Answered)));
    let _ = *talk_stops.borrow_and_update();
    phone.kiosk_says(kiosk(true, 6)).await;
    assert!(
        !talk_stops.has_changed().unwrap(),
        "screen timeout after an already-finished Answered card must not fire talk_stop"
    );

    // On-screen Stop during Hey phone still fires talk_stop.
    phone.kiosk_says(kiosk(false, 7)).await;
    phone
        .services
        .show_talk(Some(LockTalk::new(LockTalkState::Listening)));
    let _ = *talk_stops.borrow_and_update();
    phone
        .services
        .handle(DeviceCommand::Lock(LockCommand::Talk { on: false }))
        .await
        .unwrap();
    assert!(
        talk_stops.has_changed().unwrap(),
        "on-screen Stop must still fire talk_stop"
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1524_every_use_of_the_kiosk_screen_starts_the_full_auto_lock_time_again() {
    let temp = TestTempDir::new("device-lock-use");
    let phone = KioskPhone::start(temp.path(), 60).await;

    phone.screen_in_use(true, 1).await;
    phone.pass(300).await;
    assert!(!phone.services.is_locked(), "a screen in use never locks");

    phone.screen_in_use(false, 1).await;
    phone.pass(40).await;
    assert!(!phone.services.is_locked(), "40 s without use");
    // A tap that came and went before the kernel looked again.
    phone.screen_in_use(false, 2).await;
    phone.pass(40).await;
    assert!(!phone.services.is_locked(), "40 s after the last tap");
    phone.pass(25).await;
    assert!(phone.services.is_locked(), "65 s after the last tap");

    // An unlock is a use too: the old idle time does not lock it again at once.
    phone.unlock().await;
    phone.pass(40).await;
    assert!(!phone.services.is_locked(), "40 s after the unlock");
    phone.pass(25).await;
    assert!(phone.services.is_locked(), "65 s after the unlock");
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn an_unlock_while_the_auto_lock_is_still_being_saved_starts_the_full_time() {
    let temp = TestTempDir::new("device-lock-slow-save");
    let phone = KioskPhone::start(temp.path(), 60).await;
    phone.screen_in_use(false, 1).await;

    let save = phone.slow_save();
    phone.pass(65).await;
    assert!(phone.services.is_locked(), "65 s without use");
    let unlock = phone.unlock_during_a_save().await;
    save.finish().await;
    phone.settle().await;
    assert!(!phone.services.is_locked(), "right after the unlock");
    unlock.await.unwrap().unwrap();
    assert!(
        !phone.saved_as_locked(),
        "the newest state is the saved one"
    );

    phone.pass(40).await;
    assert!(!phone.services.is_locked(), "40 s after the unlock");
    phone.pass(25).await;
    assert!(phone.services.is_locked(), "65 s after the unlock");
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn a_lock_that_ended_before_the_auto_lock_looked_starts_the_full_time() {
    let temp = TestTempDir::new("device-lock-unseen");
    let phone = KioskPhone::start(temp.path(), 60).await;
    phone.screen_in_use(false, 1).await;
    phone.pass(40).await;

    // The power button locks and the person unlocks, both before either is saved and told.
    let save = phone.slow_save();
    let lock = phone.services.lock.clone();
    let power = tokio::spawn(async move { lock.lock_from_power_or_sleep().await });
    phone.settle().await;
    assert!(phone.services.is_locked(), "the power button locks");
    let unlock = phone.unlock_during_a_save().await;
    phone.pass(25).await;
    assert!(!phone.services.is_locked(), "25 s after the unlock");

    save.finish().await;
    assert!(power.await.unwrap());
    unlock.await.unwrap().unwrap();
    assert!(
        !phone.saved_as_locked(),
        "the newest state is the saved one"
    );
    phone.pass(40).await;
    assert!(phone.services.is_locked(), "65 s after the unlock");
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1524_an_open_call_holds_the_auto_lock_and_its_end_starts_the_full_time() {
    let temp = TestTempDir::new("device-lock-call-hold");
    let phone = KioskPhone::start(temp.path(), 60).await;
    phone.screen_in_use(false, 1).await;
    phone.pass(40).await;
    phone.services.set_call_active(true);
    phone.settle().await;
    phone.pass(3600).await;
    assert!(!phone.services.is_locked(), "an hour's call");
    phone.services.set_call_active(false);
    phone.settle().await;
    phone.pass(40).await;
    assert!(!phone.services.is_locked(), "40 s after the call");
    phone.pass(25).await;
    assert!(phone.services.is_locked(), "65 s after the call");

    // Power locks at once, also during a call.
    phone.unlock().await;
    phone.services.set_call_active(true);
    assert!(phone.services.lock.lock_from_power_or_sleep().await);
    assert!(phone.services.is_locked());
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1524_a_kiosk_that_cannot_say_whether_the_screen_is_used_still_locks() {
    let temp = TestTempDir::new("device-lock-use-unknown");
    let phone = KioskPhone::start(temp.path(), 60).await;
    let own = std::process::id();
    for (what, state) in [
        (
            "a compositor without idle notifications",
            serde_json::json!({"screen_blanked": false, "pid": own}),
        ),
        (
            "a file of a session that is gone",
            serde_json::json!({"screen_blanked": false, "pid": 999_999_999, "in_use": true, "uses": 1}),
        ),
        (
            "a file without its writer",
            serde_json::json!({"screen_blanked": false, "in_use": true, "uses": 1}),
        ),
        ("a broken file", serde_json::json!("?")),
    ] {
        phone.screen_in_use(true, 1).await;
        phone.pass(300).await;
        assert!(!phone.services.is_locked(), "{what}: in use before");
        phone.kiosk_says(state).await;
        phone.pass(40).await;
        assert!(!phone.services.is_locked(), "{what}: 40 s");
        phone.pass(25).await;
        assert!(phone.services.is_locked(), "{what}: 65 s");
        phone.unlock().await;
    }

    phone.screen_in_use(true, 1).await;
    std::fs::remove_file(&phone.screen_file).unwrap();
    phone.settle().await;
    phone.pass(65).await;
    assert!(phone.services.is_locked(), "a file that vanished");
    phone.unlock().await;

    // The session dies while its file says "in use": nothing changes the file, the kernel sees the process end.
    let mut session = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    phone
        .kiosk_says(serde_json::json!({
            "screen_blanked": false, "pid": session.id(), "in_use": true, "uses": 1,
        }))
        .await;
    phone.pass(300).await;
    assert!(!phone.services.is_locked(), "the session lives");
    session.kill().unwrap();
    phone.settle().await;
    phone.pass(65).await;
    assert!(phone.services.is_locked(), "the session died");
    session.wait().unwrap();
}

/// The hold comes from the kernel's own calls, and a modem that goes away in a call does not hold the phone open.
#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_1524_the_kernels_calls_hold_the_auto_lock_until_the_call_or_its_modem_is_gone() {
    use crate::calls::watcher::ModemSignal;
    let harness = LockRouterHarness::new();
    let state = harness.router.runtime_state();
    let events = tokio::spawn({
        let state = state.clone();
        async move { state.run_device_events().await }
    });
    let modem = state.calls().test_parts().0;
    let lock = &state.device_services().lock;
    let auto_lock = |expected: bool, what: &'static str| async move {
        // The calls reach the lock in another task; a lock that came too early is taken back.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            lock.set_shell_observation(Some(false), Some(true));
            let locked = lock.lock_from_auto_timer().await;
            if locked {
                let pin = DevicePin::new("");
                lock.run_command(LockCommand::Unlock { pin }, None, async { false })
                    .await
                    .unwrap();
            }
            if locked == expected {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "{what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    state.reconcile_calls(ModemSignal::Modems).await;
    auto_lock(true, "no call").await;
    let call = modem.simulate_incoming_call("0", "+491705550101").unwrap();
    state.reconcile_calls(ModemSignal::Calls).await;
    auto_lock(false, "a ringing call").await;
    modem
        .set_call_state("0", &call.id, crate::calls::ModemCallState::Active)
        .unwrap();
    state.reconcile_calls(ModemSignal::Calls).await;
    auto_lock(false, "a call that is on").await;
    modem
        .set_call_state("0", &call.id, crate::calls::ModemCallState::Terminated)
        .unwrap();
    state.reconcile_calls(ModemSignal::Calls).await;
    auto_lock(true, "the call ended").await;

    modem.simulate_incoming_call("0", "+491705550102").unwrap();
    state.reconcile_calls(ModemSignal::Calls).await;
    auto_lock(false, "a second call").await;
    modem.simulate_modem_gone();
    state.reconcile_calls(ModemSignal::Modems).await;
    auto_lock(true, "the modem went away in the call").await;
    events.abort();
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2429_power_key_tracker_cancels_lock_on_double_press_and_ignores_stop_talk() {
    use crate::device::lock::linux::{
        parse_input_event_power_key_with_time, PowerKeyEvent, PowerKeyOutcome, PowerKeyTracker,
        POWER_DOUBLE_PRESS_WINDOW,
    };

    // Verify timestamp extraction from Linux struct input_event.
    let timeval_len = std::mem::size_of::<libc::timeval>();
    let event_len = std::mem::size_of::<libc::input_event>();
    let mut raw = vec![0u8; event_len];
    let tv = libc::timeval {
        tv_sec: 123,
        tv_usec: 456_000,
    };
    // SAFETY: `tv` is POD and `raw.len() >= timeval_len`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&tv as *const libc::timeval).cast::<u8>(),
            raw.as_mut_ptr(),
            timeval_len,
        );
    }
    raw[timeval_len..timeval_len + 2].copy_from_slice(&1u16.to_ne_bytes());
    raw[timeval_len + 2..timeval_len + 4].copy_from_slice(&116u16.to_ne_bytes());
    raw[timeval_len + 4..timeval_len + 8].copy_from_slice(&1i32.to_ne_bytes());
    assert_eq!(
        parse_input_event_power_key_with_time(&raw),
        Some((PowerKeyEvent::Press, Some(Duration::from_millis(123_456))))
    );

    let mut tracker = PowerKeyTracker::default();
    let ms = Duration::from_millis;

    // Press 1 (80 ms) -> PendingLock; Press 2 (140 ms later, <= 350 ms) -> DoublePress cancels lock,
    // and Press 2 release is suppressed (does not arm a new lock).
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Press, ms(10_000), false, false),
        PowerKeyOutcome::None
    );
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Release, ms(10_080), false, false),
        PowerKeyOutcome::PendingLock
    );
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Press, ms(10_220), false, false),
        PowerKeyOutcome::DoublePress
    );
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Release, ms(10_300), false, false),
        PowerKeyOutcome::None
    );

    // Single press to stop unlocked talk (talking=true at Press) must never lock, even if
    // talking flipped false right before Release.
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Press, ms(12_000), false, true),
        PowerKeyOutcome::None
    );
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Release, ms(12_080), false, false),
        PowerKeyOutcome::None
    );

    // Next single press (with talking=false) arms PendingLock normally; a press after >350 ms is
    // not a double press.
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Press, ms(13_000), false, false),
        PowerKeyOutcome::None
    );
    assert_eq!(
        tracker.on_power_event(PowerKeyEvent::Release, ms(13_080), false, false),
        PowerKeyOutcome::PendingLock
    );
    assert_eq!(
        tracker.on_power_event(
            PowerKeyEvent::Press,
            ms(13_080) + POWER_DOUBLE_PRESS_WINDOW + ms(20),
            false,
            false
        ),
        PowerKeyOutcome::None
    );

    // LockController grace window covers talk ending right before evdev delivers the stop release.
    let dir = TestTempDir::new("row-2429-talk-grace");
    let controller = LockController::new(dir.path().join("device-lock.json"));
    assert!(!controller.talk_active_or_just_ended(ms(150)));
    controller.set_talk(Some(crate::local::LockTalk::new(
        crate::local::LockTalkState::Listening,
    )));
    assert!(controller.talk_active_or_just_ended(ms(150)));
    controller.set_talk(None);
    assert!(controller.talk_active_or_just_ended(ms(150)));
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn row_2429_unlocked_talk_stays_unlocked_and_locking_in_between_restores_locked_rules() {
    use crate::local::LockTalkState;
    let harness = LockRouterHarness::new();
    let state = harness.router.runtime_state();
    let device = state.device_services();
    // Configure a PIN and leave talk_while_locked OFF (None) with no owner voice recorded.
    device
        .lock
        .run_command(
            LockCommand::SetPin {
                current_pin: None,
                new_pin: DevicePin::new("1234"),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(!device.is_locked());
    assert!(!device.talks_while_locked());

    let events = tokio::spawn({
        let state = state.clone();
        async move { state.run_device_events().await }
    });

    // Create a real non-Assistant Room + agent and set it as `talk_to` so unlocked talk must
    // resolve and name that focused Room agent (not fall back to NoAgent / default Assistant).
    let local_terminal = harness
        .router
        .local_terminal_caller(KernelCommandSource::LocalCli, "phone-local")
        .await;
    let ws_dir = harness._temp.path().join("ws-2429");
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
                    "alias": "demo-room"
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::SessionCreated {
        session: created_session,
        agent: Some(created_agent),
        ..
    } = created
    else {
        panic!("expected SessionCreated with default room agent");
    };
    let expected_agent_name = created_agent
        .alias()
        .unwrap_or(created_agent.agent_ref())
        .to_owned();
    harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::TalkTo {
                    agent: Some(crate::local::LockTalkAgent {
                        session_id: created_session.id().to_owned(),
                        agent_id: created_agent.id().to_owned(),
                    }),
                }),
            }),
        )
        .await
        .unwrap();

    // Trigger talk while unlocked: kernel must NOT lock the phone, must resolve the focused Room
    // agent, and must NOT fail with locked-only gates (TurnedOff / VoiceNotRecorded / NoAgent).
    device
        .handle(DeviceCommand::Lock(LockCommand::Talk { on: true }))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let shown = loop {
        if let Some(talk) = device.talk() {
            break talk;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "unlocked talk never showed a state"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        !device.is_locked(),
        "unlocked double press must not lock the phone"
    );
    assert_eq!(
        shown.agent, expected_agent_name,
        "unlocked talk must target the focused non-Assistant Room agent"
    );
    assert_ne!(shown.state, LockTalkState::NoAgent);
    assert_ne!(shown.state, LockTalkState::TurnedOff);
    assert_ne!(shown.state, LockTalkState::VoiceNotRecorded);

    // Router must project `lock.talk` to the phone's own screen while unlocked, and never to a
    // remote client (row 2429).
    let own_status = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Status),
            }),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::Device {
        result: DeviceResult::Lock { lock: own_lock },
    } = own_status
    else {
        panic!("expected DeviceResult::Lock");
    };
    assert!(!own_lock.locked);
    assert!(own_lock.enforced_for_client);
    assert!(
        own_lock.talk.is_some(),
        "phone screen status must carry unlocked talk state"
    );

    let remote_status = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            relay_caller("remote-laptop-thumbprint"),
            false,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Status),
            }),
        )
        .await
        .unwrap();
    let LocalDaemonResponse::Device {
        result: DeviceResult::Lock { lock: remote_lock },
    } = remote_status
    else {
        panic!("expected DeviceResult::Lock");
    };
    assert!(!remote_lock.enforced_for_client);
    assert!(
        remote_lock.talk.is_none(),
        "remote status must not carry phone talk state"
    );

    // Router must still refuse starting unlocked talk from the page (the hardware power key owns
    // starting it), refuse remote stop-talk, and allow stopping/closing unlocked talk from the
    // phone's own screen (touch Stop/Close on UnlockedTalkPanel).
    let start_from_page = harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Talk { on: true }),
            }),
        )
        .await;
    assert!(
        start_from_page.is_err(),
        "page must not start unlocked talk via LockCommand::Talk {{ on: true }}"
    );
    let stop_from_remote = harness
        .dispatch(
            KernelCommandSource::RelayClient,
            relay_caller("remote-laptop-thumbprint"),
            false,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Talk { on: false }),
            }),
        )
        .await;
    assert!(
        stop_from_remote.is_err(),
        "remote client must not stop phone talk via LockCommand::Talk {{ on: false }}"
    );
    harness
        .dispatch(
            KernelCommandSource::LocalCli,
            local_terminal.clone(),
            true,
            LocalDaemonRequest::Device(DeviceRequest {
                command: DeviceCommand::Lock(LockCommand::Talk { on: false }),
            }),
        )
        .await
        .expect("phone screen Stop/Close must be allowed to end unlocked talk");
    let stop_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while device.talk().is_some() {
        assert!(
            tokio::time::Instant::now() < stop_deadline,
            "touch Stop/Close via router must clear unlocked talk"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Re-trigger unlocked talk so we also verify locking the phone in between clears it and
    // re-enables locked rules.
    device
        .handle(DeviceCommand::Lock(LockCommand::Talk { on: true }))
        .await
        .unwrap();
    let restart_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while device.talk().is_none() {
        assert!(
            tokio::time::Instant::now() < restart_deadline,
            "restarted unlocked talk never showed a state"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Locking the phone in between clears the unlocked talk state and re-enables locked rules.
    device
        .lock
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap();
    let clear_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while device.talk().is_some() {
        assert!(
            tokio::time::Instant::now() < clear_deadline,
            "locking in between must clear unlocked talk"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Triggering talk again while locked obeys locked rules (TurnedOff because talk_while_locked is off).
    device
        .handle(DeviceCommand::Lock(LockCommand::Talk { on: true }))
        .await
        .unwrap();
    let locked_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let locked_shown = loop {
        if let Some(talk) = device.talk() {
            break talk;
        }
        assert!(
            tokio::time::Instant::now() < locked_deadline,
            "locked talk never showed TurnedOff"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(locked_shown.state, LockTalkState::TurnedOff);
    events.abort();
}

#[tokio::test]
async fn row_1409_hey_phone_status_never_bumps_policy_changes_and_unlock_clears_talk() {
    use crate::local::{LockTalk, LockTalkState};

    let temp = TestTempDir::new("device-lock-hey-phone-review-fixes");
    let controller = LockController::new(temp.path().join("device-lock.json"));

    let mut policy = controller.subscribe_policy_changes();
    let mut hey_phone = controller.subscribe_hey_phone_changes();
    let seq_before = *policy.borrow_and_update();
    let hp_before = *hey_phone.borrow_and_update();

    // Updating hey_phone_status (downloading -> paused -> ready/None) must update snapshot
    // WITHOUT bumping policy_changes or hey_phone_changes (which would abort wait_for_wake or
    // spin the 60 s download error backoff).
    assert!(controller
        .set_hey_phone_status(Some("Downloading voice models (1.0 / 33.7 MB, 3%)".into())));
    assert_eq!(
        controller.snapshot().hey_phone_status.as_deref(),
        Some("Downloading voice models (1.0 / 33.7 MB, 3%)")
    );
    assert_eq!(*policy.borrow(), seq_before);
    assert!(!policy.has_changed().unwrap());
    assert!(!hey_phone.has_changed().unwrap());

    assert!(controller.set_hey_phone_status(None));
    assert_eq!(controller.snapshot().hey_phone_status, None);
    assert_eq!(*policy.borrow(), seq_before);
    assert!(!policy.has_changed().unwrap());
    assert!(!hey_phone.has_changed().unwrap());

    // Screen blanking must NOT bump hey_phone_changes (prevents waking error backoff or tearing
    // down the wake listener).
    controller.set_shell_observation(None, Some(true));
    assert!(!hey_phone.has_changed().unwrap());

    // Explicit SetHeyPhoneWhileLocked ("Try again" or toggle) DOES bump hey_phone_changes.
    controller
        .run_command(
            LockCommand::SetHeyPhoneWhileLocked { on: true },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(hey_phone.has_changed().unwrap());
    assert_ne!(*hey_phone.borrow_and_update(), hp_before);

    // Lock, set WaitsForUnlock talk state, unlock, then re-lock: unlock MUST clear talk() so the
    // next lock never re-opens the stale PIN pad.
    controller
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap();
    assert!(controller.set_talk(Some(LockTalk::new(LockTalkState::WaitsForUnlock))));
    assert_eq!(
        controller.talk().map(|t| t.state),
        Some(LockTalkState::WaitsForUnlock)
    );

    controller
        .run_command(
            LockCommand::Unlock {
                pin: DevicePin::new(""),
            },
            None,
            async { false },
        )
        .await
        .unwrap();
    assert!(
        controller.talk().is_none(),
        "unlock must clear LockTalk so WaitsForUnlock cannot survive across unlock/relock"
    );

    controller
        .run_command(LockCommand::Lock, None, async { false })
        .await
        .unwrap();
    assert!(controller.talk().is_none());
}
