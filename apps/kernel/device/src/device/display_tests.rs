//! Screen brightness against a logind stand-in served on a private D-Bus with logind's own object
//! paths, interfaces and errors, and a backlight directory laid out like `/sys/class/backlight`.
//! Like logind, the stand-in writes the brightness it is asked for into the backlight's file.
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{DisplayCommand, DisplayState};
use crate::test_support::TestTempDir;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use zbus::zvariant::OwnedObjectPath;

/// The OnePlus 6's panel: 1023 steps, at 314 when the test starts.
const PANEL: &str = "ae94000.dsi.0";
const SEAT: &str = "seat0";

type Listed = (String, u32, String, String, OwnedObjectPath);

/// The kernel's user, as the bus sees the test.
fn me() -> u32 {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

fn someone_else() -> u32 {
    me() + 1
}

fn session_path(index: usize) -> String {
    format!("/org/freedesktop/login1/session/s{index}")
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.login1")]
enum LogindError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotYourDevice(String),
    OperationInProgress(String),
}

/// The name sd-bus gives an errno logind passes on.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "System.Error")]
enum SystemError {
    #[zbus(error)]
    ZBus(zbus::Error),
    #[allow(clippy::upper_case_acronyms)]
    EPROTO(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Refuses {
    /// The session left the foreground between being listed and being asked.
    NotInForeground,
    /// logind refuses for a reason of its own.
    OwnReason,
}

/// What logind knows, shared by its objects, and what Chariox asked of it.
struct World {
    backlight: PathBuf,
    refuses: Option<Refuses>,
    hangs: bool,
    /// The panel's driver keeps a value it fails to write.
    driver_keeps_failed_writes: bool,
    /// Every brightness logind was asked to set: the session's object, the subsystem, the
    /// backlight and the value.
    set: Vec<(String, String, String, u32)>,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<World>>);

impl Shared {
    fn get(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

struct Manager {
    sessions: Vec<Listed>,
    world: Shared,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    async fn list_sessions(&self) -> Vec<Listed> {
        let hangs = self.world.get().hangs;
        if hangs {
            std::future::pending::<()>().await;
        }
        self.sessions.clone()
    }
}

struct Session {
    path: String,
    active: bool,
    world: Shared,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    fn set_brightness(
        &self,
        subsystem: String,
        name: String,
        brightness: u32,
    ) -> Result<(), LogindError> {
        let mut world = self.world.get();
        match world.refuses {
            Some(Refuses::NotInForeground) => {
                return Err(LogindError::NotYourDevice(
                    "Session is not in foreground, refusing.".into(),
                ))
            }
            Some(Refuses::OwnReason) => {
                return Err(LogindError::OperationInProgress(
                    "There's already a shutdown or sleep operation in progress".into(),
                ))
            }
            None => {}
        }
        std::fs::write(
            world.backlight.join(&name).join("brightness"),
            format!("{brightness}\n"),
        )
        .unwrap();
        world
            .set
            .push((self.path.clone(), subsystem, name, brightness));
        Ok(())
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        self.active
    }
}

/// A foreground session whose brightness logind lets only its owner change, and the caller is
/// not its owner.
struct OwnersSession;

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl OwnersSession {
    fn set_brightness(
        &self,
        _subsystem: String,
        _name: String,
        _brightness: u32,
    ) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::AccessDenied(
            "Only owner of session may change brightness.".into(),
        ))
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        true
    }
}

/// The foreground session of a machine whose panel driver fails every write, as the OnePlus 6's
/// does while its screen is off. logind passes the failure on.
struct FailingPanelSession {
    path: String,
    world: Shared,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl FailingPanelSession {
    fn set_brightness(
        &self,
        subsystem: String,
        name: String,
        brightness: u32,
    ) -> Result<(), SystemError> {
        let mut world = self.world.get();
        if world.driver_keeps_failed_writes {
            std::fs::write(
                world.backlight.join(&name).join("brightness"),
                format!("{brightness}\n"),
            )
            .unwrap();
        }
        world
            .set
            .push((self.path.clone(), subsystem, name, brightness));
        Err(SystemError::EPROTO(
            "Failed to write to brightness device: Protocol error".into(),
        ))
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        true
    }
}

struct Setup {
    /// The sessions logind lists: the user, the seat (empty without one) and whether the session
    /// is in the foreground. Session `n` of the list is served at `session_path(n)`.
    sessions: Vec<(u32, &'static str, bool)>,
    /// The backlights: name, type, highest value and value now.
    backlights: Vec<(&'static str, &'static str, u32, u32)>,
    logind: bool,
    /// logind answers that the foreground session is not the caller's to change.
    owners_only: bool,
    /// The panel's driver fails every write.
    panel_fails_writes: bool,
    /// Shortens the wait a test is about.
    shorten: fn(&mut DeviceWaits),
}

impl Default for Setup {
    /// The phone with its owner signed in: the phone shell on the screen as session 3. logind
    /// also lists the greeter's session of another user, the owner's login over SSH (which is
    /// active but has no seat) and the owner's text console in the background.
    fn default() -> Self {
        Self {
            sessions: vec![
                (someone_else(), SEAT, false),
                (me(), "", true),
                (me(), SEAT, false),
                (me(), SEAT, true),
            ],
            backlights: vec![(PANEL, "platform", 1023, 314)],
            logind: true,
            owners_only: false,
            panel_fails_writes: false,
            shorten: |_| {},
        }
    }
}

struct Phone {
    temp: TestTempDir,
    _bus: PrivateBus,
    _logind: Option<zbus::Connection>,
    services: DeviceServices,
    world: Shared,
}

async fn phone(setup: Setup) -> Phone {
    let temp = TestTempDir::new("device-display");
    let bus = PrivateBus::start(temp.path(), "system");
    let backlight = temp.path().join("backlight");
    std::fs::create_dir_all(&backlight).unwrap();
    for (name, kind, max, value) in &setup.backlights {
        let dir = backlight.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        std::fs::write(dir.join("max_brightness"), format!("{max}\n")).unwrap();
        std::fs::write(dir.join("brightness"), format!("{value}\n")).unwrap();
    }
    let world = Shared(Arc::new(Mutex::new(World {
        backlight: backlight.clone(),
        refuses: None,
        hangs: false,
        driver_keeps_failed_writes: false,
        set: Vec::new(),
    })));

    let logind = if setup.logind {
        let logind = bus.serve("org.freedesktop.login1").await;
        let server = logind.object_server();
        let mut sessions = Vec::new();
        for (index, (user, seat, active)) in setup.sessions.iter().enumerate() {
            let path = session_path(index);
            let foreground = *active && !seat.is_empty();
            if foreground && setup.owners_only {
                server.at(path.as_str(), OwnersSession).await.unwrap();
            } else if foreground && setup.panel_fails_writes {
                let session = FailingPanelSession {
                    path: path.clone(),
                    world: world.clone(),
                };
                server.at(path.as_str(), session).await.unwrap();
            } else {
                let session = Session {
                    path: path.clone(),
                    active: *active,
                    world: world.clone(),
                };
                server.at(path.as_str(), session).await.unwrap();
            }
            sessions.push((
                format!("s{index}"),
                *user,
                format!("user{user}"),
                (*seat).to_owned(),
                OwnedObjectPath::try_from(path).unwrap(),
            ));
        }
        let manager = Manager {
            sessions,
            world: world.clone(),
        };
        server.at("/org/freedesktop/login1", manager).await.unwrap();
        Some(logind)
    } else {
        None
    };

    let mut environment = DeviceEnvironment {
        backlight_dir: backlight,
        ..bus.environment(temp.path())
    };
    (setup.shorten)(&mut environment.waits);
    Phone {
        temp,
        _bus: bus,
        _logind: logind,
        services: DeviceServices::new(environment),
        world,
    }
}

async fn display(
    services: &DeviceServices,
    command: DisplayCommand,
) -> Result<DisplayState, DaemonError> {
    match services.handle(DeviceCommand::Display(command)).await? {
        DeviceResult::Display { display } => Ok(display),
        other => panic!("expected the screen's state, got {other:?}"),
    }
}

impl Phone {
    async fn status(&self) -> Result<DisplayState, DaemonError> {
        display(&self.services, DisplayCommand::Status).await
    }

    async fn set(&self, percent: u8) -> Result<DisplayState, DaemonError> {
        display(&self.services, DisplayCommand::SetBrightness { percent }).await
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.get()
    }

    fn backlight(&self, name: &str) -> PathBuf {
        self.temp.path().join("backlight").join(name)
    }

    /// The value in the backlight's own file.
    fn value(&self, backlight: &str) -> String {
        std::fs::read_to_string(self.backlight(backlight).join("brightness")).unwrap()
    }
}

fn percent(brightness_percent: u8) -> DisplayState {
    DisplayState { brightness_percent }
}

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

fn refusal(code: &str, message: &str) -> (String, String) {
    (code.to_owned(), message.to_owned())
}

fn display_area(result: DeviceResult) -> DeviceAvailability {
    let DeviceResult::Areas { areas } = result else {
        panic!("expected the areas");
    };
    areas
        .into_iter()
        .find(|status| status.area == DeviceArea::Display)
        .expect("display is an area")
        .availability
}

const NO_SESSION: &str =
    "The kernel's user is not signed in on the screen. Sign in on the phone screen first.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reads_the_backlight_in_percent_and_needs_no_bus() {
    let temp = TestTempDir::new("device-display-read");
    let panel = temp.path().join("backlight").join(PANEL);
    std::fs::create_dir_all(&panel).unwrap();
    std::fs::write(panel.join("max_brightness"), "1023\n").unwrap();
    std::fs::write(panel.join("brightness"), "314\n").unwrap();
    let services = DeviceServices::new(DeviceEnvironment {
        backlight_dir: temp.path().join("backlight"),
        ..DeviceEnvironment::without_buses(temp.path())
    });

    let status = display(&services, DisplayCommand::Status).await.unwrap();
    let change = display(&services, DisplayCommand::SetBrightness { percent: 50 })
        .await
        .unwrap_err();

    assert_eq!(status, percent(31));
    assert_eq!(
        code(change),
        refusal(
            "device_bus_unavailable",
            "This machine has no D-Bus system bus."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_brightness_asks_logind_for_the_owners_session_on_the_screen() {
    let phone = phone(Setup::default()).await;

    let display = phone.set(50).await.unwrap();

    assert_eq!(
        phone.world().set,
        [(
            session_path(3),
            "backlight".to_owned(),
            PANEL.to_owned(),
            512
        )]
    );
    assert_eq!(display, percent(50));
    assert_eq!(phone.status().await.unwrap(), percent(50));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn percent_maps_onto_the_backlights_range_and_never_to_zero() {
    let phone = phone(Setup {
        backlights: vec![(PANEL, "platform", 1023, 314), ("coarse", "raw", 7, 3)],
        ..Setup::default()
    })
    .await;

    let dimmest = phone.set(1).await.unwrap();
    let dimmest_value = phone.value(PANEL);
    let brightest = phone.set(100).await.unwrap();
    let brightest_value = phone.value(PANEL);

    assert_eq!((dimmest, dimmest_value.as_str()), (percent(1), "10\n"));
    assert_eq!(
        (brightest, brightest_value.as_str()),
        (percent(100), "1023\n")
    );

    // One percent of a seven-step backlight rounds to no light at all: it gets the lowest step.
    std::fs::remove_dir_all(phone.backlight(PANEL)).unwrap();
    let coarse = phone.set(1).await.unwrap();

    assert_eq!(
        (coarse, phone.value("coarse").as_str()),
        (percent(14), "1\n")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brightness_outside_1_to_100_is_refused_before_logind_is_asked() {
    let phone = phone(Setup::default()).await;

    for outside in [0, 101, 255] {
        let refused = phone.set(outside).await.unwrap_err();

        assert_eq!(
            code(refused),
            refusal(
                "display_brightness_invalid",
                "Brightness is 1 to 100 percent; 0 would leave the screen black. Send a percent in that range."
            ),
            "{outside}"
        );
    }
    assert!(phone.world().set.is_empty());
    assert_eq!(phone.value(PANEL), "314\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_backlight_says_so() {
    let phone = phone(Setup {
        backlights: Vec::new(),
        ..Setup::default()
    })
    .await;

    let status = phone.status().await.unwrap_err();
    let change = phone.set(50).await.unwrap_err();
    let area = display_area(phone.services.handle(DeviceCommand::Areas).await.unwrap());

    let absent = refusal(
        "display_absent",
        "This machine has no screen backlight. A monitor's brightness is set on the monitor itself.",
    );
    assert_eq!(code(status), absent);
    assert_eq!(code(change), absent);
    assert!(phone.world().set.is_empty());
    assert_eq!(
        area,
        DeviceAvailability::Absent {
            reason: "This machine has no screen backlight.".to_owned()
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_owner_on_the_screen_nothing_is_set() {
    let nobody = Vec::new();
    let someone_else_on_the_screen = vec![(someone_else(), SEAT, true)];
    let owner_in_the_background = vec![(me(), SEAT, false), (someone_else(), SEAT, true)];
    let owner_over_ssh_only = vec![(me(), "", true)];
    for sessions in [
        nobody,
        someone_else_on_the_screen,
        owner_in_the_background,
        owner_over_ssh_only,
    ] {
        let listed = format!("{sessions:?}");
        let phone = phone(Setup {
            sessions,
            ..Setup::default()
        })
        .await;

        let refused = phone.set(50).await.unwrap_err();

        assert_eq!(
            code(refused),
            refusal("display_no_session", NO_SESSION),
            "{listed}"
        );
        assert!(phone.world().set.is_empty(), "{listed}");
        assert_eq!(phone.value(PANEL), "314\n", "{listed}");
        // Reading stays possible: it does not go through a session.
        assert_eq!(phone.status().await.unwrap(), percent(31), "{listed}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_left_the_foreground_meanwhile_is_no_session() {
    let phone = phone(Setup::default()).await;
    phone.world().refuses = Some(Refuses::NotInForeground);

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(code(refused), refusal("display_no_session", NO_SESSION));
    assert_eq!(phone.value(PANEL), "314\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_permission_says_who_may_change_the_screen() {
    let phone = phone(Setup {
        owners_only: true,
        ..Setup::default()
    })
    .await;

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "device_permission_denied",
            "This machine does not let Chariox change the screen brightness. Use the machine's own settings, or ask whoever set it up to allow this for Chariox."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_keeps_what_logind_said_for_the_log() {
    let log = crate::logging::capture::start();
    let phone = phone(Setup::default()).await;
    phone.world().refuses = Some(Refuses::OwnReason);

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "display_refused",
            "The screen service of this machine refused it. Try again."
        )
    );
    assert!(
        logged(
            &log,
            "logind refused a brightness change",
            "There's already a shutdown or sleep operation in progress"
        ),
        "{:?}",
        log.records()
    );
    assert_eq!(phone.value(PANEL), "314\n");
}

/// A phone whose panel driver fails every write, with the backlight's power state as given:
/// 4 while the screen is off, 0 while it is on.
async fn phone_with_failing_panel(bl_power: &str) -> Phone {
    let phone = phone(Setup {
        panel_fails_writes: true,
        ..Setup::default()
    })
    .await;
    std::fs::write(phone.backlight(PANEL).join("bl_power"), bl_power).unwrap();
    phone
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_the_panel_kept_while_its_write_failed_is_set() {
    let log = crate::logging::capture::start();
    let phone = phone_with_failing_panel("4\n").await;
    phone.world().driver_keeps_failed_writes = true;

    let display = phone.set(50).await.unwrap();

    assert_eq!(display, percent(50));
    assert_eq!(phone.value(PANEL), "512\n");
    assert_eq!(phone.world().set.len(), 1);
    assert!(
        logged(
            &log,
            "logind refused a brightness change",
            "Failed to write to brightness device: Protocol error"
        ),
        "{:?}",
        log.records()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_that_fails_with_the_screen_off_says_to_turn_the_screen_on() {
    let phone = phone_with_failing_panel("4\n").await;

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "display_screen_off",
            "The screen is off. Turn it on, then set the brightness."
        )
    );
    assert_eq!(phone.value(PANEL), "314\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_that_fails_with_the_screen_on_stays_a_refusal() {
    let phone = phone_with_failing_panel("0\n").await;

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "display_refused",
            "The screen service of this machine refused it. Try again."
        )
    );
    assert_eq!(phone.value(PANEL), "314\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_refusal_of_logind_itself_is_read_as_the_screen_being_off() {
    let phone = phone(Setup::default()).await;
    std::fs::write(phone.backlight(PANEL).join("bl_power"), "4\n").unwrap();
    phone.world().refuses = Some(Refuses::NotInForeground);

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(code(refused), refusal("display_no_session", NO_SESSION));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_logind_that_never_answers_ends_the_request() {
    let phone = phone(Setup {
        shorten: |waits| waits.call = Duration::from_millis(300),
        ..Setup::default()
    })
    .await;
    phone.world().hangs = true;

    let refused = phone.set(50).await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "display_unavailable",
            "The screen service of this machine did not answer in time. Try again."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_logind_reads_the_screen_and_says_why_it_cannot_set_it() {
    let phone = phone(Setup {
        logind: false,
        ..Setup::default()
    })
    .await;

    let status = phone.status().await.unwrap();
    let refused = phone.set(50).await.unwrap_err();
    let area = display_area(phone.services.handle(DeviceCommand::Areas).await.unwrap());

    assert_eq!(status, percent(31));
    assert_eq!(
        code(refused),
        refusal(
            "display_unavailable",
            "The screen service of this machine does not answer. Try again, and restart the machine if it stays this way."
        )
    );
    assert_eq!(
        area,
        DeviceAvailability::Absent {
            reason: "logind is not running on this machine.".to_owned()
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_several_backlights_the_firmwares_wins_then_the_platforms() {
    let laptop = vec![
        ("amdgpu_bl1", "raw", 255, 255),
        ("nvidia_wmi_ec_backlight", "firmware", 100, 40),
        ("thinkpad_screen", "platform", 15, 15),
    ];
    let phone = phone(Setup {
        backlights: laptop,
        ..Setup::default()
    })
    .await;

    let status = phone.status().await.unwrap();
    let area = display_area(phone.services.handle(DeviceCommand::Areas).await.unwrap());
    let display = phone.set(60).await.unwrap();

    assert_eq!(status, percent(40));
    assert_eq!(
        area,
        DeviceAvailability::Available {
            service: "logind backlight nvidia_wmi_ec_backlight".to_owned()
        }
    );
    assert_eq!(display, percent(60));
    assert_eq!(phone.world().set.len(), 1);
    assert_eq!(phone.world().set[0].2, "nvidia_wmi_ec_backlight");
    assert_eq!(phone.value("amdgpu_bl1"), "255\n");
    assert_eq!(phone.value("thinkpad_screen"), "15\n");

    // Without the firmware's backlight the platform's comes before the raw one.
    std::fs::remove_dir_all(phone.backlight("nvidia_wmi_ec_backlight")).unwrap();

    assert_eq!(phone.status().await.unwrap(), percent(100));
    phone.set(20).await.unwrap();
    assert_eq!(phone.world().set[1].2, "thinkpad_screen");
    assert_eq!(phone.value("thinkpad_screen"), "3\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backlight_that_does_not_tell_its_range_is_neither_read_nor_set() {
    let unreadable = refusal(
        "display_unavailable",
        "The screen's backlight does not tell its brightness. Try again.",
    );
    let phone = phone(Setup {
        backlights: vec![(PANEL, "platform", 0, 0)],
        ..Setup::default()
    })
    .await;

    assert_eq!(code(phone.status().await.unwrap_err()), unreadable);
    assert_eq!(code(phone.set(50).await.unwrap_err()), unreadable);

    std::fs::remove_file(phone.backlight(PANEL).join("max_brightness")).unwrap();

    assert_eq!(code(phone.status().await.unwrap_err()), unreadable);
    assert_eq!(code(phone.set(50).await.unwrap_err()), unreadable);
    assert!(phone.world().set.is_empty());
}
