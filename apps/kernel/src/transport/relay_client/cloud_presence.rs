// SPDX-License-Identifier: AGPL-3.0-only

//! Cloud presence publication: one request at a time, newest intent wins.
//!
//! A blocking HTTP request cannot be cancelled once sent, so overlapping
//! publishes could land out of order and leave Cloud showing an online kernel
//! offline. One worker sends the newest intent, retries it promptly after a
//! failure, and drops intents a newer one has replaced.

use std::future::Future;
use std::sync::{Arc, Mutex, Weak};

use chariox_relay::protocol::DaemonRegistration;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::runtime::cloud_relay_control::DirectScreenRoute;
use crate::runtime::router::CommandRouter;

// The final offline intent can be behind one request already in flight.
const CLOUD_PRESENCE_SHUTDOWN_TIMEOUT: Duration =
    crate::runtime::cloud_api_client::CLOUD_PRESENCE_REQUEST_TIMEOUT
        .saturating_add(Duration::from_secs(1))
        .saturating_mul(2);

const CLOUD_PRESENCE_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
// Keep online presence retries capped at 5 s so a connected kernel recovers promptly after a brief
// Cloud rejection; back off up to 5 minutes only for offline intents during prolonged outages.
const CLOUD_PRESENCE_ONLINE_RETRY_MAX_DELAY: Duration = Duration::from_secs(5);
const CLOUD_PRESENCE_OFFLINE_RETRY_MAX_DELAY: Duration = Duration::from_secs(300);
const CLOUD_PRESENCE_OFFLINE_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PresenceIntent {
    online: bool,
    screens: usize,
    route: Option<DirectScreenRoute>,
    reason: String,
    delay: Duration,
}

pub(super) struct CloudPresencePublisher {
    intent: Arc<watch::Sender<PresenceIntent>>,
    worker: JoinHandle<()>,
    registration: Arc<Mutex<Option<Arc<DaemonRegistration>>>>,
}

/// Only admitted sessions count. A suspended handshake cannot keep a machine online.
pub(super) struct DirectPresence(Weak<watch::Sender<PresenceIntent>>);

pub(super) struct ActiveScreen(Weak<watch::Sender<PresenceIntent>>);

impl DirectPresence {
    pub(super) fn advertise(&self, route: Option<DirectScreenRoute>) {
        if let Some(intent) = self.0.upgrade() {
            intent.send_modify(|state| {
                state.route = route;
                state.reason = "direct screen endpoint changed".into();
                state.delay = Duration::ZERO;
            });
        }
    }

    pub(super) fn connected(&self) -> ActiveScreen {
        if let Some(intent) = self.0.upgrade() {
            intent.send_if_modified(|state| {
                state.screens += 1;
                if !state.online && state.screens == 1 {
                    state.reason = "direct screen connected".into();
                    state.delay = Duration::ZERO;
                    return true;
                }
                false
            });
        }
        ActiveScreen(self.0.clone())
    }
}

impl Drop for ActiveScreen {
    fn drop(&mut self) {
        if let Some(intent) = self.0.upgrade() {
            intent.send_if_modified(|state| {
                state.screens -= 1;
                if !state.online && state.screens == 0 {
                    state.reason = "last direct screen disconnected".into();
                    state.delay = Duration::ZERO;
                    return true;
                }
                false
            });
        }
    }
}

impl CloudPresencePublisher {
    pub(super) fn direct(&self) -> DirectPresence {
        DirectPresence(Arc::downgrade(&self.intent))
    }

    pub(super) fn start(router: Arc<CommandRouter>) -> Self {
        Self::start_with(move |intent, registration| {
            let router = Arc::clone(&router);
            async move {
                match super::connection_state::publish_cloud_presence(
                    &router,
                    intent.online,
                    &intent.reason,
                    intent.route.as_ref(),
                    registration.as_deref(),
                )
                .await
                {
                    super::connection_state::CloudPresencePublishOutcome::Published => Ok(()),
                    outcome => Err(format!("{outcome:?}")),
                }
            }
        })
    }

    pub(super) fn update_registration(&self, registration: &DaemonRegistration) {
        *self
            .registration
            .lock()
            .expect("presence registration lock") = Some(Arc::new(registration.clone()));
    }

    fn start_with<P, F>(publish: P) -> Self
    where
        P: Fn(PresenceIntent, Option<Arc<DaemonRegistration>>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        let (intent, intents) = watch::channel(PresenceIntent::default());
        let registration = Arc::new(Mutex::new(None::<Arc<DaemonRegistration>>));
        let latest = Arc::clone(&registration);
        let worker = tokio::spawn(run_presence_worker(intents, move |intent| {
            let registration = latest.lock().expect("presence registration lock").clone();
            publish(intent, registration)
        }));
        Self {
            intent: Arc::new(intent),
            worker,
            registration,
        }
    }

    /// Replace whatever is pending with this state; it is sent next.
    pub(super) fn publish(&self, online: bool, reason: impl Into<String>) {
        self.intent.send_modify(|intent| {
            intent.online = online;
            intent.reason = reason.into();
            intent.delay = Duration::ZERO;
        });
    }

    pub(super) fn publish_transient_offline(&self, reason: impl Into<String>) {
        self.intent.send_modify(|intent| {
            intent.online = false;
            intent.reason = reason.into();
            intent.delay = CLOUD_PRESENCE_OFFLINE_GRACE;
        });
    }

    /// Drain the final intent before the runtime drops its tasks on shutdown.
    pub(super) async fn finish(self) {
        let Self {
            intent, mut worker, ..
        } = self;
        drop(intent);
        match tokio::time::timeout(CLOUD_PRESENCE_SHUTDOWN_TIMEOUT, &mut worker).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => crate::logging::warn_with_fields(
                "daemon.relay_client",
                "cloud presence worker failed during shutdown",
                serde_json::json!({ "error": error.to_string() }),
            ),
            Err(_) => {
                worker.abort();
                let _ = worker.await;
                crate::logging::warn_with_fields(
                    "daemon.relay_client",
                    "cloud presence shutdown timed out",
                    serde_json::json!({
                        "timeout_ms": CLOUD_PRESENCE_SHUTDOWN_TIMEOUT.as_millis(),
                    }),
                );
            }
        }
    }
}

async fn run_presence_worker<P, F>(mut intents: watch::Receiver<PresenceIntent>, publish: P)
where
    P: Fn(PresenceIntent) -> F,
    F: Future<Output = Result<(), String>>,
{
    // A direct session still needs fresh HTTP presence to renew after the
    // relay stops sending heartbeats. Keep both paths on the same writer.
    let mut refresh_direct = false;
    loop {
        tokio::select! {
            changed = intents.changed() => {
                if changed.is_err() { break; }
            }
            _ = tokio::time::sleep(super::CLOUD_RELAY_PRESENCE_REFRESH_INTERVAL), if refresh_direct => {}
        }
        let mut intent = intents.borrow_and_update().clone();
        refresh_direct = !intent.online && (intent.screens > 0 || intent.route.is_some());
        if refresh_direct {
            intent.online = true;
            intent.reason = "direct screen available".into();
            intent.delay = Duration::ZERO;
        }
        if !intent.delay.is_zero() {
            let replaced = tokio::select! {
                changed = intents.changed() => {
                    if changed.is_ok() { intents.mark_changed(); true } else { false }
                }
                _ = tokio::time::sleep(intent.delay) => false,
            };
            if replaced {
                continue;
            }
        }
        let mut attempt = 0_u32;
        while publish_once(&publish, &intent, attempt).await.is_err() {
            let delay = presence_retry_delay(attempt, intent.online);
            attempt = attempt.saturating_add(1);
            tokio::select! {
                changed = intents.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    intents.mark_changed();
                    break;
                }
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }
    // A session task may still be closing when its connector shuts down.
    if refresh_direct {
        let offline = PresenceIntent {
            reason: "direct service stopped".into(),
            ..Default::default()
        };
        let _ = publish_once(&publish, &offline, 0).await;
    }
}

async fn publish_once<P, F>(publish: &P, intent: &PresenceIntent, attempt: u32) -> Result<(), ()>
where
    P: Fn(PresenceIntent) -> F,
    F: Future<Output = Result<(), String>>,
{
    publish(intent.clone()).await.map_err(|outcome| {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "cloud presence publish will retry",
            serde_json::json!({
                "online": intent.online,
                "reason": intent.reason,
                "outcome": outcome,
                "attempt": attempt,
                "retry_ms": presence_retry_delay(attempt, intent.online).as_millis(),
            }),
        );
    })
}

fn presence_retry_delay(attempt: u32, online: bool) -> Duration {
    let (max_shift, max_delay) = if online {
        (3, CLOUD_PRESENCE_ONLINE_RETRY_MAX_DELAY)
    } else {
        (9, CLOUD_PRESENCE_OFFLINE_RETRY_MAX_DELAY)
    };
    CLOUD_PRESENCE_RETRY_BASE_DELAY
        .saturating_mul(1_u32 << attempt.min(max_shift))
        .min(max_delay)
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;
