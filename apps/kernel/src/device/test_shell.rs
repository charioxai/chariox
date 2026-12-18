//! A stand-in for a shell's notification service, with the bus name, object path, interface and
//! method signatures of the Desktop Notifications Specification.
#![allow(
    clippy::too_many_arguments,
    reason = "Notify has the eight arguments the specification gives it"
)]
use super::test_bus::PrivateBus;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zbus::zvariant::OwnedValue;

/// One `Notify` call as the service received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) id: u32,
    pub(crate) app_name: String,
    pub(crate) replaces_id: u32,
    pub(crate) app_icon: String,
    pub(crate) summary: String,
    pub(crate) body: String,
    pub(crate) actions: Vec<String>,
    pub(crate) desktop_entry: Option<String>,
    pub(crate) urgency: Option<u8>,
    pub(crate) category: Option<String>,
    pub(crate) fb_profile: Option<String>,
    pub(crate) expire_timeout: i32,
}

/// One `org.sigxcpu.Feedback.TriggerFeedback` call recorded by the stand-in phone shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FeedbackCall {
    pub(crate) app_id: String,
    pub(crate) event: String,
    pub(crate) timeout: i32,
}

#[derive(Default)]
pub(crate) struct World {
    pub(crate) capabilities: Vec<String>,
    /// The service takes calls and never answers them.
    pub(crate) hangs: bool,
    pub(crate) capability_reads: u32,
    /// Calls the service took, answered or not.
    pub(crate) calls: u32,
    pub(crate) sent: Vec<Sent>,
    pub(crate) closed: Vec<u32>,
    /// Number of `org.gnome.ScreenSaver.SimulateUserActivity` wake calls received.
    pub(crate) screen_wakes: u32,
    /// `org.sigxcpu.Feedback.TriggerFeedback` sound/vibration calls received.
    pub(crate) feedback: Vec<FeedbackCall>,
    last_id: u32,
}

#[derive(Clone, Default)]
pub(crate) struct ShellWorld(Arc<Mutex<World>>);

impl ShellWorld {
    /// Phosh's notification service on the phone: body, markup and the rest it lists.
    pub(crate) fn phosh() -> Self {
        let world = Self::default();
        world.get().capabilities = ["body", "body-markup", "actions", "icon-static", "sound"]
            .map(str::to_owned)
            .to_vec();
        world
    }

    pub(crate) fn get(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }

    /// The `Notify` calls so far, once there are `count` of them.
    pub(crate) async fn sent(&self, count: usize) -> Vec<Sent> {
        self.until(|world| (world.sent.len() >= count).then(|| world.sent.clone()))
            .await
            .unwrap_or_else(|| panic!("the shell was asked {:?}", self.get().sent))
    }

    /// The `CloseNotification` calls so far, once there are `count` of them.
    pub(crate) async fn closed(&self, count: usize) -> Vec<u32> {
        self.until(|world| (world.closed.len() >= count).then(|| world.closed.clone()))
            .await
            .unwrap_or_else(|| panic!("the shell was asked to close {:?}", self.get().closed))
    }

    /// Waits until the service took `count` calls, whether it answers them or not.
    pub(crate) async fn called(&self, count: u32) {
        self.until(|world| (world.calls >= count).then_some(()))
            .await
            .unwrap_or_else(|| panic!("the shell took {} calls", self.get().calls));
    }

    async fn until<T>(&self, ready: impl Fn(&World) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(value) = ready(&self.get()) {
                return Some(value);
            }
            if Instant::now() > deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits until at least `count` `SimulateUserActivity` wake calls have arrived.
    pub(crate) async fn screen_wakes(&self, count: u32) -> u32 {
        self.until(|world| (world.screen_wakes >= count).then_some(world.screen_wakes))
            .await
            .unwrap_or_else(|| {
                panic!(
                    "the shell recorded {} screen wakes",
                    self.get().screen_wakes
                )
            })
    }

    /// Waits until at least `count` `feedbackd` calls have arrived.
    pub(crate) async fn feedback(&self, count: usize) -> Vec<FeedbackCall> {
        self.until(|world| (world.feedback.len() >= count).then(|| world.feedback.clone()))
            .await
            .unwrap_or_else(|| panic!("the shell recorded feedback {:?}", self.get().feedback))
    }

    /// Runs the notification, screensaver wake, and feedbackd stand-ins on `bus` for as long as
    /// the returned connection lives.
    pub(crate) async fn serve(&self, bus: &PrivateBus) -> zbus::Connection {
        zbus::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", Service(self.clone()))
            .unwrap()
            .serve_at("/org/gnome/ScreenSaver", ScreenSaverStandIn(self.clone()))
            .unwrap()
            .serve_at("/org/sigxcpu/Feedback", FeedbackStandIn(self.clone()))
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .name("org.gnome.ScreenSaver")
            .unwrap()
            .name("org.sigxcpu.Feedback")
            .unwrap()
            .build()
            .await
            .unwrap()
    }
}

/// Stops a running service the way its exit looks on the bus: the name loses its owner.
pub(crate) async fn stop(service: zbus::Connection) {
    service
        .release_name("org.freedesktop.Notifications")
        .await
        .unwrap();
}

struct Service(ShellWorld);

impl Service {
    async fn answer_or_hang(&self) {
        let hangs = {
            let mut world = self.0.get();
            world.calls += 1;
            world.hangs
        };
        if hangs {
            std::future::pending::<()>().await;
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Service {
    async fn get_capabilities(&self) -> Vec<String> {
        self.answer_or_hang().await;
        let mut world = self.0.get();
        world.capability_reads += 1;
        world.capabilities.clone()
    }

    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        self.answer_or_hang().await;
        let mut world = self.0.get();
        let id = if replaces_id == 0 {
            world.last_id += 1;
            world.last_id
        } else {
            replaces_id
        };
        let desktop_entry = hints
            .get("desktop-entry")
            .and_then(|value| value.downcast_ref::<&str>().ok())
            .map(str::to_owned);
        let urgency = hints
            .get("urgency")
            .and_then(|value| value.downcast_ref::<u8>().ok());
        let category = hints
            .get("category")
            .and_then(|value| value.downcast_ref::<&str>().ok())
            .map(str::to_owned);
        let fb_profile = hints
            .get("x-phosh-fb-profile")
            .and_then(|value| value.downcast_ref::<&str>().ok())
            .map(str::to_owned);
        world.sent.push(Sent {
            id,
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            desktop_entry,
            urgency,
            category,
            fb_profile,
            expire_timeout,
        });
        id
    }

    async fn close_notification(&self, id: u32) {
        self.answer_or_hang().await;
        self.0.get().closed.push(id);
    }
}

struct ScreenSaverStandIn(ShellWorld);

#[zbus::interface(name = "org.gnome.ScreenSaver")]
impl ScreenSaverStandIn {
    async fn simulate_user_activity(&self) {
        self.0.get().screen_wakes += 1;
    }
}

struct FeedbackStandIn(ShellWorld);

#[zbus::interface(name = "org.sigxcpu.Feedback")]
impl FeedbackStandIn {
    async fn trigger_feedback(
        &self,
        app_id: String,
        event: String,
        _hints: HashMap<String, OwnedValue>,
        timeout: i32,
    ) -> u32 {
        let mut world = self.0.get();
        world.feedback.push(FeedbackCall {
            app_id,
            event,
            timeout,
        });
        world.feedback.len() as u32
    }
}
