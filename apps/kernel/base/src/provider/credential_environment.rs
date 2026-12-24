use std::collections::BTreeMap;

use zeroize::{Zeroize, Zeroizing};

/// Secret environment values resolved for one provider launch.
///
/// This type deliberately has no serde implementation. It may live long enough
/// to restart a provider process, but must never enter provider-run persistence,
/// relay payloads, projections, or diagnostics.
#[derive(Default, PartialEq, Eq)]
pub struct ProviderCredentialEnvironment {
    values: BTreeMap<String, Zeroizing<String>>,
}

impl ProviderCredentialEnvironment {
    pub fn insert(&mut self, name: impl Into<String>, value: Zeroizing<String>) {
        self.values.insert(name.into(), value);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn remove(&mut self, name: &str) -> Option<Zeroizing<String>> {
        self.values.remove(name)
    }
}

impl Clone for ProviderCredentialEnvironment {
    fn clone(&self) -> Self {
        let values = self
            .values
            .iter()
            .map(|(name, value)| (name.clone(), Zeroizing::new(value.to_string())))
            .collect();
        Self { values }
    }
}

impl Drop for ProviderCredentialEnvironment {
    fn drop(&mut self) {
        for value in self.values.values_mut() {
            value.zeroize();
        }
        self.values.clear();
    }
}

impl std::fmt::Debug for ProviderCredentialEnvironment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderCredentialEnvironment")
            .field("value_count", &self.values.len())
            .finish()
    }
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct ProviderCredentialDeliveryProbeState {
    expected: ProviderCredentialEnvironment,
    observations: BTreeMap<&'static str, bool>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProviderLifecycleFailureStage {
    Spawn,
    Bind,
    End,
}

#[cfg(any(test, feature = "test-support"))]
fn provider_lifecycle_failure_injections(
) -> &'static std::sync::Mutex<std::collections::BTreeSet<(String, ProviderLifecycleFailureStage)>>
{
    static INJECTIONS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeSet<(String, ProviderLifecycleFailureStage)>>,
    > = std::sync::OnceLock::new();
    INJECTIONS.get_or_init(Default::default)
}

#[cfg(any(test, feature = "test-support"))]
pub struct ProviderLifecycleFailureInjection {
    provider_run_id: String,
    stage: ProviderLifecycleFailureStage,
}

#[cfg(any(test, feature = "test-support"))]
impl ProviderLifecycleFailureInjection {
    pub fn install(provider_run_id: &str, stage: ProviderLifecycleFailureStage) -> Self {
        provider_lifecycle_failure_injections()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((provider_run_id.to_string(), stage));
        Self {
            provider_run_id: provider_run_id.to_string(),
            stage,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ProviderLifecycleFailureInjection {
    fn drop(&mut self) {
        provider_lifecycle_failure_injections()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(self.provider_run_id.clone(), self.stage));
    }
}

#[cfg(any(test, feature = "test-support"))]
struct ProviderInitializationHoldState {
    released: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
    limit: std::time::Duration,
    entered: std::sync::atomic::AtomicBool,
    holding: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "test-support"))]
fn provider_initialization_holds(
) -> &'static std::sync::Mutex<BTreeMap<String, std::sync::Arc<ProviderInitializationHoldState>>> {
    static HOLDS: std::sync::OnceLock<
        std::sync::Mutex<BTreeMap<String, std::sync::Arc<ProviderInitializationHoldState>>>,
    > = std::sync::OnceLock::new();
    HOLDS.get_or_init(Default::default)
}

/// Holds the provider handshake of every run an agent launches, as a stalled provider does,
/// until released or for at most `limit`: code that still waits on it fails, not hangs.
#[cfg(any(test, feature = "test-support"))]
pub struct ProviderInitializationHold {
    agent_id: String,
    state: std::sync::Arc<ProviderInitializationHoldState>,
}

#[cfg(any(test, feature = "test-support"))]
impl ProviderInitializationHold {
    pub fn install(agent_id: &str, limit: std::time::Duration) -> Self {
        let state = std::sync::Arc::new(ProviderInitializationHoldState {
            released: std::sync::Mutex::new(false),
            changed: std::sync::Condvar::new(),
            limit,
            entered: Default::default(),
            holding: Default::default(),
        });
        provider_initialization_holds()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent_id.to_string(), state.clone());
        Self {
            agent_id: agent_id.to_string(),
            state,
        }
    }

    /// A handshake reached the hold.
    pub fn entered(&self) -> bool {
        self.state.entered.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A handshake is waiting in the hold now.
    pub fn holding(&self) -> bool {
        self.state.holding.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn release(&self) {
        *self
            .state
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.state.changed.notify_all();
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ProviderInitializationHold {
    fn drop(&mut self) {
        provider_initialization_holds()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.agent_id);
        self.release();
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn wait_out_provider_initialization_hold_for_test(
    run: &crate::provider::RuntimeProviderRun,
) {
    let Some(state) = run.agent_instance_id().and_then(|agent_id| {
        provider_initialization_holds()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(agent_id)
            .cloned()
    }) else {
        return;
    };
    state
        .entered
        .store(true, std::sync::atomic::Ordering::SeqCst);
    state
        .holding
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let released = state
        .released
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    drop(
        state
            .changed
            .wait_timeout_while(released, state.limit, |released| !*released),
    );
    state
        .holding
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(any(test, feature = "test-support"))]
fn provider_credential_delivery_probes(
) -> &'static std::sync::Mutex<BTreeMap<String, ProviderCredentialDeliveryProbeState>> {
    static PROBES: std::sync::OnceLock<
        std::sync::Mutex<BTreeMap<String, ProviderCredentialDeliveryProbeState>>,
    > = std::sync::OnceLock::new();
    PROBES.get_or_init(Default::default)
}

#[cfg(any(test, feature = "test-support"))]
pub struct ProviderCredentialDeliveryProbe {
    provider_run_id: String,
}

#[cfg(any(test, feature = "test-support"))]
impl ProviderCredentialDeliveryProbe {
    pub fn install(provider_run_id: &str, expected: &[(&str, &str)]) -> Self {
        let mut environment = ProviderCredentialEnvironment::default();
        for (name, value) in expected {
            environment.insert(*name, Zeroizing::new((*value).to_string()));
        }
        provider_credential_delivery_probes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                provider_run_id.to_string(),
                ProviderCredentialDeliveryProbeState {
                    expected: environment,
                    observations: BTreeMap::new(),
                },
            );
        Self {
            provider_run_id: provider_run_id.to_string(),
        }
    }

    pub fn observed_exactly(&self, stage: &'static str) -> bool {
        provider_credential_delivery_probes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&self.provider_run_id)
            .and_then(|probe| probe.observations.get(stage))
            .copied()
            .unwrap_or(false)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ProviderCredentialDeliveryProbe {
    fn drop(&mut self) {
        provider_credential_delivery_probes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.provider_run_id);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn record_provider_credential_delivery_for_test(
    provider_run_id: &str,
    stage: &'static str,
    credentials: &ProviderCredentialEnvironment,
) -> bool {
    let mut probes = provider_credential_delivery_probes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(probe) = probes.get_mut(provider_run_id) else {
        return false;
    };
    probe
        .observations
        .insert(stage, credentials == &probe.expected);
    true
}

#[cfg(any(test, feature = "test-support"))]
pub fn take_provider_lifecycle_failure_for_test(
    provider_run_id: &str,
    stage: ProviderLifecycleFailureStage,
) -> bool {
    provider_lifecycle_failure_injections()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&(provider_run_id.to_string(), stage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_names_and_values() {
        let mut environment = ProviderCredentialEnvironment::default();
        environment.insert(
            "CLAUDE_CODE_OAUTH_TOKEN",
            Zeroizing::new("top-secret-token".to_string()),
        );

        let debug = format!("{environment:?}");
        assert!(!debug.contains("CLAUDE_CODE_OAUTH_TOKEN"));
        assert!(!debug.contains("top-secret-token"));
        assert!(debug.contains("value_count: 1"));
    }
}
