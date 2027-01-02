//! Row 2091: the address strangers open. Cloud gives it out and knows whether it is open, but this
//! machine decides: it opens here only after Cloud has it, and it is shut here first without
//! waiting on Cloud or on any in-flight open.
use super::KernelRuntimeState;
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::{
    cloud_error_is_retryable, cloud_error_reason, set_agent_trigger_address,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// When Cloud is told again that an address is shut. Until it knows, its visitors are refused here.
const TELL_AGAIN: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(5 * 60),
    Duration::from_secs(60 * 60),
];

type TriggerKey = (String, String);
type TriggerLockMap = BTreeMap<TriggerKey, Arc<tokio::sync::Mutex<()>>>;

/// Tracks per-trigger open/close generations and per-trigger Cloud serialization locks so that
/// opening one address never blocks other Rooms or triggers, and closing shuts and persists
/// immediately while invalidating any in-flight open.
#[derive(Debug, Clone)]
pub struct PublicAddressCoordinator {
    generations: Arc<Mutex<BTreeMap<TriggerKey, u64>>>,
    closed_in_cloud: Arc<Mutex<BTreeMap<TriggerKey, u64>>>,
    locks: Arc<Mutex<TriggerLockMap>>,
    retry_delays: Arc<Mutex<[Duration; 3]>>,
}

impl Default for PublicAddressCoordinator {
    fn default() -> Self {
        Self {
            generations: Arc::default(),
            closed_in_cloud: Arc::default(),
            locks: Arc::default(),
            retry_delays: Arc::new(Mutex::new(TELL_AGAIN)),
        }
    }
}

impl PublicAddressCoordinator {
    pub fn set_retry_delays(&self, delays: [Duration; 3]) {
        *self
            .retry_delays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = delays;
    }

    fn retry_delays(&self) -> [Duration; 3] {
        *self
            .retry_delays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn already_closed_in_cloud(&self, session_id: &str, trigger_id: &str, generation: u64) -> bool {
        self.closed_in_cloud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(session_id.to_string(), trigger_id.to_string()))
            .is_some_and(|&closed_gen| closed_gen >= generation)
    }

    fn mark_closed_in_cloud(&self, session_id: &str, trigger_id: &str, generation: u64) {
        let mut closed = self
            .closed_in_cloud
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = closed
            .entry((session_id.to_string(), trigger_id.to_string()))
            .or_insert(0);
        if generation > *entry {
            *entry = generation;
        }
    }
    pub fn bump(&self, session_id: &str, trigger_id: &str) -> u64 {
        let mut generations = self
            .generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = generations
            .entry((session_id.to_string(), trigger_id.to_string()))
            .or_insert(0);
        *entry = entry.wrapping_add(1);
        *entry
    }

    pub fn current(&self, session_id: &str, trigger_id: &str) -> u64 {
        self.generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(session_id.to_string(), trigger_id.to_string()))
            .copied()
            .unwrap_or(0)
    }

    pub fn trigger_lock(&self, session_id: &str, trigger_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry((session_id.to_string(), trigger_id.to_string()))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}

pub(super) fn closed_while_opening() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "public address",
        message: "the address was closed while Chariox Cloud was opening it".into(),
    }
}

impl KernelRuntimeState {
    /// Asks Cloud for the trigger's address and to let strangers find it. A machine that is not
    /// linked has none; its operator's own service may still lead visitors to it.
    pub(super) async fn open_cloud_address(
        &self,
        session_id: &str,
        agent_id: &str,
        trigger_id: &str,
        expected_generation: u64,
    ) -> Result<Option<String>, DaemonError> {
        let lock = self
            .owned
            .public_address_changes
            .trigger_lock(session_id, trigger_id);
        let _changing = lock.lock().await;
        if self
            .owned
            .public_address_changes
            .current(session_id, trigger_id)
            != expected_generation
        {
            return Err(closed_while_opening());
        }
        let Some(profile) = self.linked_public_address_profile() else {
            return Ok(None);
        };
        set_agent_trigger_address(
            profile,
            session_id.into(),
            agent_id.into(),
            trigger_id.into(),
            true,
        )
        .await
        .map(Some)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "public address",
            message: match cloud_error_reason(&error) {
                Some(reason) => format!("Chariox Cloud did not open the address: {reason}"),
                None => {
                    "Chariox Cloud cannot be reached, so the address stays closed; try again in a moment"
                        .into()
                }
            },
        })
    }

    /// Tells Cloud, after the address was shut or its trigger removed. The owner does not wait for it.
    pub(super) fn close_cloud_address(&self, session_id: &str, agent_id: &str, trigger_id: &str) {
        let state = self.clone();
        let [session_id, agent_id, trigger_id] =
            [session_id, agent_id, trigger_id].map(str::to_string);
        let generation = self
            .owned
            .public_address_changes
            .current(&session_id, &trigger_id);
        let delays = self.owned.public_address_changes.retry_delays();
        tokio::spawn(async move {
            let lock = state
                .owned
                .public_address_changes
                .trigger_lock(&session_id, &trigger_id);
            for wait in delays.map(Some).into_iter().chain([None]) {
                {
                    let _changing = lock.lock().await;
                    let Some(profile) = state.linked_public_address_profile() else {
                        return;
                    };
                    if state.trigger_is_open(&session_id, &trigger_id) {
                        return;
                    }
                    let current = state
                        .owned
                        .public_address_changes
                        .current(&session_id, &trigger_id);
                    let target_gen = generation.max(current);
                    if state.owned.public_address_changes.already_closed_in_cloud(
                        &session_id,
                        &trigger_id,
                        target_gen,
                    ) {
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
                        Ok(_) => {
                            state.owned.public_address_changes.mark_closed_in_cloud(
                                &session_id,
                                &trigger_id,
                                target_gen,
                            );
                            return;
                        }
                        Err(_) => return,
                    }
                }
                match wait {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => return,
                }
            }
        });
    }

    pub(super) fn trigger_is_open(&self, session_id: &str, trigger_id: &str) -> bool {
        let session = self.owned.session_store.get_session(session_id);
        session.is_ok_and(|session| {
            session
                .agent_triggers()
                .iter()
                .any(|trigger| trigger.id() == trigger_id && trigger.open_to_everybody())
        })
    }

    fn linked_public_address_profile(&self) -> Option<PersistedCloudRelayProfile> {
        let profile = self.owned.config_projection.snapshot().cloud_relay?;
        let linked = profile.kernel_credential.as_deref();
        linked
            .is_some_and(|credential| !credential.is_empty())
            .then_some(profile)
    }
}
