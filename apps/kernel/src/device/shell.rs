// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The machine's desktop notification service (`org.freedesktop.Notifications` on the session
//! bus), which a phone shell or a desktop serves to show notifications. The kernel shows the
//! owner's Inbox cards there, so they appear where the machine's own notifications do with no
//! Chariox client open. A machine without a session bus, which is every server, has none.
use super::{bus_name, error_name, log_debug, uncached, Bus, DeviceServices};
use futures_util::StreamExt as _;
use std::collections::HashMap;
use zbus::fdo::DBusProxy;
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule, MessageStream};

const SERVICE: &str = "org.freedesktop.Notifications";
const SCREENSAVER_SERVICE: &str = "org.gnome.ScreenSaver";
const FEEDBACK_SERVICE: &str = "org.sigxcpu.Feedback";
/// What the shell names as the sender.
const APP_NAME: &str = "Chariox";
/// The desktop entry of the Chariox app on a machine with a shell (`chariox.desktop`): the shell
/// takes the icon from it and brings that app forward when the person taps the notification.
const DESKTOP_ENTRY: &str = "chariox";
/// Phosh feedbackd profile hint for audible + haptic lock-screen alerts when not in DND.
const PHOSH_FB_PROFILE: &str = "full";
/// Owner changes of one name are rare; a queue this long never fills between two reads.
const OWNER_CHANGES_QUEUED: usize = 16;

/// Freedesktop notification urgency level (Desktop Notifications Specification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellAlertUrgency {
    /// High-priority informational notice (`urgency = 1`).
    Normal,
    /// Needs-you card, incoming call, or incoming message (`urgency = 2`).
    Critical,
}

impl ShellAlertUrgency {
    const fn as_u8(self) -> u8 {
        match self {
            Self::Normal => 1,
            Self::Critical => 2,
        }
    }
}

/// Delivery metadata for a banner-worthy card shown on the OS shell and locked phone (Row 1226).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShellAlert {
    pub(crate) urgency: ShellAlertUrgency,
    pub(crate) category: &'static str,
    /// `org.sigxcpu.Feedback` event name (Mobian/Phosh sound + vibration).
    pub(crate) feedback_event: &'static str,
}

impl ShellAlert {
    pub(crate) const fn notice() -> Self {
        Self {
            urgency: ShellAlertUrgency::Normal,
            category: "x-chariox.notice",
            feedback_event: "message-new-instant",
        }
    }

    pub(crate) const fn needs_you() -> Self {
        Self {
            urgency: ShellAlertUrgency::Critical,
            category: "x-chariox.needs-you",
            feedback_event: "message-new-instant",
        }
    }

    pub(crate) const fn message() -> Self {
        Self {
            urgency: ShellAlertUrgency::Critical,
            category: "im.received",
            feedback_event: "message-new-instant",
        }
    }

    pub(crate) const fn incoming_call() -> Self {
        Self {
            urgency: ShellAlertUrgency::Critical,
            category: "x-chariox.call",
            feedback_event: "phone-incoming-call",
        }
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
    fn close_notification(&self, id: u32) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.gnome.ScreenSaver",
    default_service = "org.gnome.ScreenSaver",
    default_path = "/org/gnome/ScreenSaver"
)]
trait ScreenSaverWake {
    fn simulate_user_activity(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.sigxcpu.Feedback",
    default_service = "org.sigxcpu.Feedback",
    default_path = "/org/sigxcpu/Feedback"
)]
trait Feedback {
    fn trigger_feedback(
        &self,
        app_id: &str,
        event: &str,
        hints: HashMap<&str, Value<'_>>,
        timeout: i32,
    ) -> zbus::Result<u32>;
}

/// The session bus and whether a notification service runs on it now.
pub(crate) struct Shell {
    bus: Connection,
    owner_changes: MessageStream,
    present: bool,
    /// Whether the running service reads the body as markup; asked once per service start.
    body_markup: Option<bool>,
    /// The device pack's `audio` program, which may play alert sound and vibration instead of feedbackd.
    pack_audio: Option<crate::device_interface::PackClient>,
}

impl DeviceServices {
    /// The session bus of this machine's shell, or `None` on a machine that has none. Every
    /// call made on it ends within the shell wait, so a stuck shell holds nothing up.
    pub(crate) async fn shell(&self) -> Option<Shell> {
        let bus = self
            .connect(Bus::Session, self.environment.waits.shell_notify)
            .await
            .ok()?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|rule| rule.interface("org.freedesktop.DBus"))
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg(0, SERVICE))
            .map(|rule| rule.build());
        let watched = async {
            // The match is added before the name is asked for, so no start is missed between.
            let owner_changes =
                MessageStream::for_match_rule(rule?, &bus, Some(OWNER_CHANGES_QUEUED)).await?;
            let present = DBusProxy::new(&bus)
                .await?
                .name_has_owner(bus_name(SERVICE))
                .await?;
            zbus::Result::Ok((owner_changes, present))
        };
        match watched.await {
            Ok((owner_changes, present)) => Some(Shell {
                bus,
                owner_changes,
                present,
                body_markup: None,
                pack_audio: self
                    .environment
                    .devices
                    .socket(crate::device_interface::Service::Audio)
                    .map(|socket| {
                        crate::device_interface::PackClient::new(
                            crate::device_interface::Service::Audio,
                            socket,
                        )
                    }),
            }),
            Err(error) => {
                log_debug(
                    "the session bus does not say whether a notification service runs",
                    serde_json::json!({"error": error_name(&error)}),
                );
                None
            }
        }
    }
}

impl Shell {
    /// Whether a notification service runs now.
    pub(crate) fn present(&self) -> bool {
        self.present
    }

    /// Waits until the notification service starts, stops or is replaced by another, and says
    /// whether one runs then. `None` once the session bus is gone. Every notification id of the
    /// service before the change is void after it.
    pub(crate) async fn presence_changed(&mut self) -> Option<bool> {
        loop {
            let change = self.owner_changes.next().await?.ok()?;
            let body = change.body();
            let Ok((name, _, new_owner)) = body.deserialize::<(&str, &str, &str)>() else {
                continue;
            };
            if name != SERVICE {
                continue;
            }
            self.present = !new_owner.is_empty();
            self.body_markup = None;
            return Some(self.present);
        }
    }

    /// Shows a notification of plain text, in place of the notification `replaces` when that
    /// is given, and returns the id the service gave it. `None` when the service refused or did
    /// not answer in time: the Inbox card is the notification, this is only one more place
    /// that shows it.
    pub(crate) async fn show(
        &mut self,
        replaces: Option<u32>,
        summary: &str,
        body: &str,
        alert: ShellAlert,
    ) -> Option<u32> {
        let shown = async {
            let service = uncached(NotificationsProxy::builder(&self.bus)).await?;
            let markup = match self.body_markup {
                Some(markup) => markup,
                None => {
                    let capabilities = service.get_capabilities().await?;
                    let markup = capabilities.iter().any(|name| name == "body-markup");
                    self.body_markup = Some(markup);
                    markup
                }
            };
            let body = if markup {
                std::borrow::Cow::Owned(escaped(body))
            } else {
                std::borrow::Cow::Borrowed(body)
            };
            let hints = HashMap::from([
                ("desktop-entry", Value::from(DESKTOP_ENTRY)),
                ("urgency", Value::from(alert.urgency.as_u8())),
                ("category", Value::from(alert.category)),
                ("x-phosh-fb-profile", Value::from(PHOSH_FB_PROFILE)),
            ]);
            // No actions: the kernel has nothing to open on a tap, and the shell brings the
            // Chariox app forward by its desktop entry. -1 leaves the time on screen to the shell.
            service
                .notify(
                    APP_NAME,
                    replaces.unwrap_or(0),
                    "",
                    summary,
                    &body,
                    &[],
                    hints,
                    -1,
                )
                .await
        };
        match shown.await {
            Ok(id) => Some(id),
            Err(error) => {
                // What the shell said could quote the card it was asked to show.
                log_debug(
                    "the shell did not show a notification",
                    serde_json::json!({"error": error_name(&error)}),
                );
                None
            }
        }
    }

    /// Wakes a blanked/locked phone screen and plays sound + vibration (`feedbackd`) for a newly
    /// arrived banner-worthy card when Do Not Disturb is off (Row 1226). Both calls are best-effort
    /// on standard session-bus services and are silent no-ops on desktops without them.
    pub(crate) async fn alert_locked_device(&self, alert: ShellAlert) {
        let wake = async {
            uncached(ScreenSaverWakeProxy::builder(&self.bus))
                .await?
                .simulate_user_activity()
                .await
        };
        // Sound and vibration: the device pack's audio program when it plays alerts, else feedbackd (the
        // generic implementation of the audio service's feedback).
        let pack_played = match self.pack_audio.clone() {
            Some(client) => {
                let event = alert.feedback_event;
                let urgency = match alert.urgency {
                    ShellAlertUrgency::Normal => {
                        crate::device_interface::wire::services::audio::Urgency::Normal
                    }
                    ShellAlertUrgency::Critical => {
                        crate::device_interface::wire::services::audio::Urgency::Critical
                    }
                };
                tokio::task::spawn_blocking(move || {
                    crate::device_interface::SocketCallAudioBridge::new(client)
                        .feedback(event, urgency)
                })
                .await
                .is_ok_and(|played| played.is_ok())
            }
            None => false,
        };
        let feedback = async {
            if pack_played {
                return Ok(0);
            }
            let hints: HashMap<&str, Value<'_>> = HashMap::new();
            uncached(FeedbackProxy::builder(&self.bus))
                .await?
                .trigger_feedback(DESKTOP_ENTRY, alert.feedback_event, hints, -1)
                .await
        };
        let (wake_res, fb_res) = tokio::join!(wake, feedback);
        if let Err(error) = wake_res {
            log_debug(
                "screen wake unavailable on session bus",
                serde_json::json!({"service": SCREENSAVER_SERVICE, "error": error_name(&error)}),
            );
        }
        if let Err(error) = fb_res {
            log_debug(
                "feedbackd alert unavailable on session bus",
                serde_json::json!({"service": FEEDBACK_SERVICE, "event": alert.feedback_event, "error": error_name(&error)}),
            );
        }
    }

    /// The notification service that numbers the ids: the session bus (its id, new with every
    /// boot) and the service on it (its unique name, new when the shell restarts). Ids from
    /// another instance belong to whatever that service shows now, maybe another app's
    /// notification. `None` when the bus does not say.
    pub(crate) async fn service_instance(&self) -> Option<String> {
        let dbus = DBusProxy::new(&self.bus).await.ok()?;
        let bus_id = dbus.get_id().await.ok()?;
        let owner = dbus.get_name_owner(bus_name(SERVICE)).await.ok()?;
        Some(format!("{bus_id}/{owner}"))
    }

    /// Takes the notification `id` off the shell. One the person already dismissed is gone,
    /// which the service answers with an error that changes nothing.
    pub(crate) async fn close(&self, id: u32) {
        let closed = async {
            uncached(NotificationsProxy::builder(&self.bus))
                .await?
                .close_notification(id)
                .await
        };
        if let Err(error) = closed.await {
            log_debug(
                "the shell did not close a notification",
                serde_json::json!({"id": id, "error": error_name(&error)}),
            );
        }
    }
}

/// Text for a service that reads the body as markup: what would start a tag or an entity is
/// written as the entity that shows it.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}
