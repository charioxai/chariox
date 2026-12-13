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
/// What the shell names as the sender.
const APP_NAME: &str = "Chariox";
/// The desktop entry of the Chariox app on a machine with a shell (`chariox.desktop`): the shell
/// takes the icon from it and brings that app forward when the person taps the notification.
const DESKTOP_ENTRY: &str = "chariox";
/// Owner changes of one name are rare; a queue this long never fills between two reads.
const OWNER_CHANGES_QUEUED: usize = 16;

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

/// The session bus and whether a notification service runs on it now.
pub(crate) struct Shell {
    bus: Connection,
    owner_changes: MessageStream,
    present: bool,
    /// Whether the running service reads the body as markup; asked once per service start.
    body_markup: Option<bool>,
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
            let hints = HashMap::from([("desktop-entry", Value::from(DESKTOP_ENTRY))]);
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
