//! A kernel newer than the web that issues its relay tokens has no relay connection until the web
//! is updated. The person is told on this device, in the relay status and in the offline report
//! for as long as that lasts.

use super::*;
use crate::device::DeviceCondition;
use crate::local::RelayRegistrationRefusal;
use crate::runtime::cloud_relay_connection_executor::{WEB_OLDER_NEXT_STEP, WEB_OLDER_REASON};

pub(super) fn says_web_is_older(refresh_error: &str) -> bool {
    refresh_error.contains(WEB_OLDER_REASON)
}

/// What the person was last told; nothing right after a start, when a notice of an earlier run
/// can still stand.
#[derive(Default)]
pub(super) struct WebOlderWatch {
    told: Option<bool>,
    since_ms: Option<u64>,
}

impl WebOlderWatch {
    pub(super) async fn stands(
        &mut self,
        router: &CommandRouter,
        state: &RwLock<RelayClientState>,
        relay_url: &str,
        retry_in: Duration,
    ) {
        let now = crate::session::unix_epoch_ms();
        let since_ms = *self.since_ms.get_or_insert(now);
        state.write().await.set_registration_refusal(
            relay_url,
            RelayRegistrationRefusal {
                reason: WEB_OLDER_REASON.into(),
                next_step: WEB_OLDER_NEXT_STEP.into(),
                since_ms,
                next_retry_at_ms: Some(now.saturating_add(retry_in.as_millis() as u64)),
            },
        );
        self.tell(router, true);
    }

    pub(super) async fn ended(&mut self, router: &CommandRouter, state: &RwLock<RelayClientState>) {
        if self.since_ms.take().is_some() {
            state.write().await.clear_registration_refusal();
        }
        self.tell(router, false);
    }

    fn tell(&mut self, router: &CommandRouter, holds: bool) {
        if self.told == Some(holds) {
            return;
        }
        match router
            .runtime_state()
            .reconcile_device_notice(DeviceCondition::WebOlder, holds)
        {
            Ok(()) => self.told = Some(holds),
            // Not told: the next pass tries again.
            Err(error) => crate::logging::warn_with_fields(
                "daemon.relay_client",
                "the notice that the web is older than this device was not saved",
                serde_json::json!({ "holds": holds, "error": error.to_string() }),
            ),
        }
    }
}
