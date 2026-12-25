//! Row 2091: the address strangers open. Cloud gives it out and knows whether it is open, but this
//! machine decides: it opens here only after Cloud has it, and it is shut here first.
use super::KernelRuntimeState;
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::{
    cloud_error_is_retryable, cloud_error_reason, set_agent_trigger_address,
};
use std::time::Duration;

/// When Cloud is told again that an address is shut. Until it knows, its visitors are refused here.
const TELL_AGAIN: [Duration; 3] = if cfg!(test) {
    [Duration::from_millis(50); 3]
} else {
    [
        Duration::from_secs(30),
        Duration::from_secs(5 * 60),
        Duration::from_secs(60 * 60),
    ]
};

impl KernelRuntimeState {
    /// Asks Cloud for the trigger's address and to let strangers find it. A machine that is not
    /// linked has none; its operator's own service may still lead visitors to it.
    pub(super) async fn open_cloud_address(
        &self,
        session_id: &str,
        agent_id: &str,
        trigger_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let Some(profile) = self.linked_profile() else {
            return Ok(None);
        };
        set_agent_trigger_address(profile, session_id.into(), agent_id.into(), trigger_id.into(), true)
            .await
            .map(Some)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "public address",
                message: match cloud_error_reason(&error) {
                    Some(reason) => format!("Chariox Cloud did not open the address: {reason}"),
                    None => "Chariox Cloud cannot be reached, so the address stays closed; try again in a moment".into(),
                },
            })
    }

    /// Tells Cloud, after the address was shut or its trigger removed. The owner does not wait for it.
    pub(super) fn close_cloud_address(&self, session_id: &str, agent_id: &str, trigger_id: &str) {
        let state = self.clone();
        let [session_id, agent_id, trigger_id] =
            [session_id, agent_id, trigger_id].map(str::to_string);
        tokio::spawn(async move {
            for wait in TELL_AGAIN.map(Some).into_iter().chain([None]) {
                {
                    let _changing = state.owned.public_address_changes.lock().await;
                    let Some(profile) = state.linked_profile() else {
                        return;
                    };
                    if state.trigger_is_open(&session_id, &trigger_id) {
                        return;
                    }
                    let told = set_agent_trigger_address(
                        profile,
                        session_id.clone(),
                        agent_id.clone(),
                        trigger_id.clone(),
                        false,
                    );
                    match told.await {
                        Err(error) if cloud_error_is_retryable(&error) => {}
                        _ => return,
                    }
                }
                match wait {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => return,
                }
            }
        });
    }

    fn trigger_is_open(&self, session_id: &str, trigger_id: &str) -> bool {
        let session = self.owned.session_store.get_session(session_id);
        session.is_ok_and(|session| {
            session
                .agent_triggers()
                .iter()
                .any(|trigger| trigger.id() == trigger_id && trigger.open_to_everybody())
        })
    }

    fn linked_profile(&self) -> Option<PersistedCloudRelayProfile> {
        let profile = self.owned.config_projection.snapshot().cloud_relay?;
        let linked = profile.kernel_credential.as_deref();
        linked
            .is_some_and(|credential| !credential.is_empty())
            .then_some(profile)
    }
}

#[cfg(test)]
#[path = "agent_trigger_address_tests.rs"]
mod tests;
