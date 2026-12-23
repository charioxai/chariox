//! Screen brightness: read from the kernel's backlight files and set through logind, as the phone
//! shell sets it, so it needs no special permission. logind changes a backlight only for the
//! session in the foreground of a seat, and the kernel runs outside that session, so it names
//! the foreground session of its own user.
use super::{log_warn, refusal_name, timed_out, uncached, vanished, Tell};
use crate::error::DaemonError;
use crate::local::{DisplayCommand, DisplayState};
use std::future::Future;
use std::path::{Path, PathBuf};
use zbus::zvariant::OwnedObjectPath;
use zbus::Connection;

const NOT_YOUR_DEVICE: &str = "org.freedesktop.login1.NotYourDevice";

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    /// Every session: its id, the user's id and name, its seat (empty without one) and its object.
    fn list_sessions(&self) -> zbus::Result<Vec<(String, u32, String, String, OwnedObjectPath)>>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    fn set_brightness(&self, subsystem: &str, name: &str, brightness: u32) -> zbus::Result<()>;
    /// The session is the one in the foreground of its seat.
    #[zbus(property)]
    fn active(&self) -> zbus::Result<bool>;
}

/// Says each change of the screen's brightness until the caller stops waiting. The kernel's
/// backlight class notifies the backlight's files whenever the brightness is set, by anyone:
/// the notification is taken as it comes, and no file is read on a timer. Ends at once on a
/// machine without a backlight.
pub(super) async fn follow(backlight_dir: &Path, tell: &Tell) {
    let Some(panel) = Panel::find(backlight_dir) else {
        return;
    };
    match watch_files(&panel.dir, tell) {
        Ok(_watcher) => {
            // A change made while the watch was being set up reached nobody: said once, so
            // whoever watches reads what is so now.
            tell.changed();
            // The watch lasts as long as this waits.
            std::future::pending::<()>().await;
        }
        Err(error) => log_warn(
            "the backlight's files cannot be followed",
            serde_json::json!({"panel": panel.name, "error": error.to_string()}),
        ),
    }
}

/// Says each change of the files at `path`, a directory or one file, while the watcher is kept.
pub(super) fn watch_files(path: &Path, tell: &Tell) -> notify::Result<notify::RecommendedWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher as _};
    let said = tell.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // Reading a file is no change; a watch that lost events may have missed one.
        if !matches!(event, Ok(event) if matches!(event.kind, EventKind::Access(_))) {
            said.changed();
        }
    })?;
    watcher.watch(path, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

/// The backlight of the machine's own screen: a directory of `/sys/class/backlight`.
pub(super) struct Panel {
    /// The name logind knows the backlight by.
    pub(super) name: String,
    dir: PathBuf,
}

impl Panel {
    /// The backlight the desktop uses when a machine has several: one of the firmware before one
    /// of the platform before a raw one, as the kernel's backlight documentation asks, then the
    /// first by name.
    pub(super) fn find(backlight_dir: &Path) -> Option<Self> {
        std::fs::read_dir(backlight_dir)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let kind = std::fs::read_to_string(entry.path().join("type")).unwrap_or_default();
                let rank = match kind.trim() {
                    "firmware" => 0,
                    "platform" => 1,
                    _ => 2,
                };
                Some((rank, name, entry.path()))
            })
            .min()
            .map(|(_, name, dir)| Self { name, dir })
    }

    fn number(&self, file: &str) -> Result<u32, DaemonError> {
        let path = self.dir.join(file);
        let read = std::fs::read_to_string(&path);
        let number = read.as_ref().ok().and_then(|text| text.trim().parse().ok());
        number.ok_or_else(|| {
            log_warn(
                "the backlight file holds no number",
                serde_json::json!({"path": path.display().to_string(), "read": format!("{read:?}")}),
            );
            unreadable()
        })
    }

    /// The backlight says the screen is switched off: its power state is anything but on.
    pub(super) fn is_screen_off(&self) -> bool {
        self.screen_off()
    }

    fn screen_off(&self) -> bool {
        std::fs::read_to_string(self.dir.join("bl_power"))
            .ok()
            .and_then(|power| power.trim().parse::<u32>().ok())
            .is_some_and(|power| power != 0)
    }

    /// The highest brightness value of this backlight; never zero.
    fn max(&self) -> Result<u32, DaemonError> {
        match self.number("max_brightness")? {
            0 => {
                log_warn(
                    "the backlight has no brightness range",
                    serde_json::json!({"panel": self.name}),
                );
                Err(unreadable())
            }
            max => Ok(max),
        }
    }

    fn state(&self) -> Result<DisplayState, DaemonError> {
        let max = u64::from(self.max()?);
        let value = u64::from(self.number("brightness")?);
        Ok(DisplayState {
            brightness_percent: ((value * 100 + max / 2) / max).min(100) as u8,
        })
    }

    /// The backlight's value for a percent, rounded. Never zero, whatever the range: a black
    /// screen strands the person in front of it.
    fn value(&self, percent: u8) -> Result<u32, DaemonError> {
        let max = u64::from(self.max()?);
        Ok(((u64::from(percent) * max + 50) / 100).clamp(1, max) as u32)
    }
}

pub(super) struct Display<'a> {
    backlight_dir: &'a Path,
}

impl<'a> Display<'a> {
    pub(super) fn new(backlight_dir: &'a Path) -> Self {
        Self { backlight_dir }
    }

    /// Reading needs no bus, so `system` is connected only for a change.
    pub(super) async fn run(
        &self,
        command: DisplayCommand,
        system: impl Future<Output = Result<Connection, DaemonError>>,
    ) -> Result<DisplayState, DaemonError> {
        let panel = Panel::find(self.backlight_dir).ok_or_else(|| {
            failure(
                "display_absent",
                "This machine has no screen backlight. A monitor's brightness is set on the monitor itself.",
            )
        })?;
        if let DisplayCommand::SetBrightness { percent } = command {
            if !(1..=100).contains(&percent) {
                return Err(failure(
                    "display_brightness_invalid",
                    "Brightness is 1 to 100 percent; 0 would leave the screen black. Send a percent in that range.",
                ));
            }
            let value = panel.value(percent)?;
            let system = system.await?;
            let set = foreground_session(&system)
                .await?
                .set_brightness("backlight", &panel.name, value)
                .await;
            if let Err(error) = set {
                let refusal = Refusal::of(&error);
                // Some panels fail a write while the screen is off and keep the value all the
                // same (the OnePlus 6's does): the screen comes back on at it, so the change is
                // made. The backlight's own file says which it was.
                if panel.number("brightness").ok() != Some(value) {
                    return Err(if refusal == Refusal::Refused && panel.screen_off() {
                        failure(
                            "display_screen_off",
                            "The screen is off. Turn it on, then set the brightness.",
                        )
                    } else {
                        refusal.says()
                    });
                }
            }
        }
        panel.state()
    }
}

/// The session of the kernel's user that has a seat and is in its foreground: the one whose
/// owner logind lets change the screen.
async fn foreground_session(bus: &Connection) -> Result<SessionProxy<'_>, DaemonError> {
    // SAFETY: geteuid takes no arguments and cannot fail.
    let own_user = unsafe { libc::geteuid() };
    let manager = uncached(ManagerProxy::builder(bus))
        .await
        .map_err(refused)?;
    for (_id, user, _name, seat, path) in manager.list_sessions().await.map_err(refused)? {
        if user != own_user || seat.is_empty() {
            continue;
        }
        let session = uncached(SessionProxy::builder(bus).path(path).map_err(refused)?)
            .await
            .map_err(refused)?;
        match session.active().await {
            Ok(true) => return Ok(session),
            Ok(false) => {}
            // Ended since logind listed it.
            Err(error) if vanished(&error) => {}
            Err(error) => return Err(refused(error)),
        }
    }
    Err(no_session())
}

fn failure(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

fn no_session() -> DaemonError {
    failure(
        "display_no_session",
        "The kernel's user is not signed in on the screen. Sign in on the phone screen first.",
    )
}

fn unreadable() -> DaemonError {
    failure(
        "display_unavailable",
        "The screen's backlight does not tell its brightness. Try again.",
    )
}

/// How logind did not do what it was asked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Refusal {
    TimedOut,
    /// The session lost its seat or the foreground since it was picked.
    NoSession,
    PermissionDenied,
    /// logind answered with an error of its own.
    Refused,
    Unavailable,
}

impl Refusal {
    /// Sorts logind's error; what logind itself said goes to the log.
    fn of(error: &zbus::Error) -> Self {
        if timed_out(error) {
            return Self::TimedOut;
        }
        match refusal_name(error).as_deref() {
            Some(NOT_YOUR_DEVICE) => Self::NoSession,
            Some("org.freedesktop.DBus.Error.AccessDenied") => Self::PermissionDenied,
            Some(name)
                if !matches!(
                    name,
                    "org.freedesktop.DBus.Error.ServiceUnknown"
                        | "org.freedesktop.DBus.Error.NameHasNoOwner"
                        | "org.freedesktop.DBus.Error.NoReply"
                ) =>
            {
                log_warn(
                    "logind refused a brightness change",
                    serde_json::json!({"error": error.to_string()}),
                );
                Self::Refused
            }
            _ => {
                log_warn(
                    "logind does not answer a brightness change",
                    serde_json::json!({"error": error.to_string()}),
                );
                Self::Unavailable
            }
        }
    }

    /// The refusal in plain words.
    fn says(self) -> DaemonError {
        match self {
            Self::TimedOut => failure(
                "display_unavailable",
                "logind did not answer in time. Try again.",
            ),
            Self::NoSession => no_session(),
            Self::PermissionDenied => failure(
                "device_permission_denied",
                "This machine does not let Chariox change the screen brightness. Run the kernel as the user who is signed in on the screen.",
            ),
            Self::Refused => failure(
                "display_refused",
                "logind refused that; its reason is in the kernel's log. Try again.",
            ),
            Self::Unavailable => failure(
                "display_unavailable",
                "logind does not answer. Check that it runs on this machine, then try again.",
            ),
        }
    }
}

fn refused(error: zbus::Error) -> DaemonError {
    Refusal::of(&error).says()
}
