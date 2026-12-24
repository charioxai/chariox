use chariox_relay::protocol::{DaemonRegistration, RelayProviderAccountSummary};
use tokio::runtime::{Handle, Runtime, RuntimeFlavor};

use super::leased_agent_table::LeasedAgentCount;
use crate::account_profile::ProviderAccountProfileRegistry;
use crate::app::DaemonApp;
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE;
use crate::session::SessionStateStore;

/// What a relay registration is built from. The runtime keeps a copy, so the relay connector
/// builds its registration without the app lock: built under it, a registration that waited for
/// one of these stores kept every app operation waiting with it (row 963).
#[derive(Clone)]
pub(crate) struct RelayRegistrationSource {
    config_projection: DaemonConfigProjectionStore,
    sessions: SessionStateStore,
    provider_account_profiles: ProviderAccountProfileRegistry,
    durable_state: DurableKernelStateStore,
    leased_agents: LeasedAgentCount,
    available_providers: Vec<String>,
    kernel_started_at_ms: u64,
}

impl RelayRegistrationSource {
    pub(crate) fn registration(&self) -> DaemonRegistration {
        // A renewal installs its token in the projection before the durable write lands.
        let config = self.config_projection.snapshot();
        let provider_accounts = self
            .provider_account_profiles
            .list(crate::session::DEFAULT_LOCAL_USER_ID, None)
            .unwrap_or_default()
            .into_iter()
            .map(|account| {
                let copyable = account.auth_state
                    == crate::account_profile::ProviderAccountAuthState::Authenticated
                    && (crate::account_profile::native_login_relative_paths(&account.provider)
                        .is_some()
                        || (account.provider == "claude"
                            && self
                                .provider_account_profiles
                                .credential_source_profile_id(
                                    crate::session::DEFAULT_LOCAL_USER_ID,
                                    &account.provider,
                                    &account.profile_id,
                                )
                                .and_then(|source| {
                                    crate::provider::provider_account_credential_uses_vault(
                                        crate::session::DEFAULT_LOCAL_USER_ID,
                                        &account.provider,
                                        &source,
                                    )
                                })
                                .unwrap_or(false)));
                RelayProviderAccountSummary {
                    provider: account.provider,
                    state: serde_json::to_value(account.auth_state)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_else(|| "unknown".to_string()),
                    copyable,
                    auth_type: None,
                    account_id: Some(account.profile_id),
                    email: account.identity_summary,
                    organization_id: None,
                    organization_name: None,
                    subscription_type: account.plan,
                    alias: Some(account.label),
                }
            })
            .collect();
        DaemonRegistration {
            machine_alias: config.machine_name(),
            os_machine_name: config.os_machine_name(),
            machine_name_chosen: config.machine_name_chosen(),
            auth_token: config.relay_token.unwrap_or_default(),
            daemon_id: config.daemon_id,
            machine_id: config.host_machine_id,
            os_name: Some(config.os_name),
            kernel_started_at_ms: self.kernel_started_at_ms,
            daemon_alias: None,
            kernel_alias: None,
            public_key: config.relay_public_key,
            capabilities: [
                "kernel_websocket".to_string(),
                "relay_request_proxy".to_string(),
                "relay_peer_transport".to_string(),
                "execution_lease_management".to_string(),
                chariox_relay::auth::VISITOR_CAPABILITY.to_string(),
            ]
            .into_iter()
            .chain(crate::runtime::state::control_capabilities(
                &self.durable_state,
            ))
            .collect(),
            available_providers: self.available_providers.clone(),
            provider_accounts,
            accepting_remote_leases: config.accept_remote_leases,
            leased_agent_count: self.leased_agents.get(),
            local_session_count: self.sessions.list_sessions().len() as u32,
            local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        }
    }
}

impl DaemonApp {
    pub(crate) fn relay_registration_source(&self) -> RelayRegistrationSource {
        RelayRegistrationSource {
            config_projection: self.config_projection.clone(),
            sessions: self.sessions.clone(),
            provider_account_profiles: self.provider_account_profiles.clone(),
            durable_state: self.durable_state.clone(),
            leased_agents: self.leased_agents.count(),
            available_providers: self.providers.registry().advertised_provider_ids(),
            kernel_started_at_ms: self.started_at_ms,
        }
    }

    pub(crate) fn block_on_relay_future<F, T>(&self, future: F) -> Result<T, DaemonError>
    where
        F: std::future::Future<Output = Result<T, DaemonError>> + Send,
        T: Send,
    {
        if let Ok(handle) = Handle::try_current() {
            match handle.runtime_flavor() {
                RuntimeFlavor::MultiThread => {
                    tokio::task::block_in_place(|| handle.block_on(future))
                }
                RuntimeFlavor::CurrentThread => std::thread::scope(|scope| {
                    std::thread::Builder::new()
                        .stack_size(KERNEL_RUNTIME_THREAD_STACK_SIZE)
                        .spawn_scoped(scope, move || relay_runtime()?.block_on(future))
                        .map_err(|error| DaemonError::LocalTransport {
                            operation: "start relay runtime worker thread",
                            message: error.to_string(),
                        })?
                        .join()
                        .map_err(|_| DaemonError::LocalTransport {
                            operation: "block relay future",
                            message: "relay runtime worker thread panicked".to_string(),
                        })?
                }),
                _ => Err(DaemonError::LocalTransport {
                    operation: "block relay future",
                    message: "unsupported tokio runtime flavor for blocking relay future"
                        .to_string(),
                }),
            }
        } else {
            relay_runtime()?.block_on(future)
        }
    }
}

/// Relay futures run peer requests and Vault credential transfers, as deep as kernel work.
fn relay_runtime() -> Result<Runtime, DaemonError> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .build()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "create relay runtime",
            message: error.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_relay_future_uses_a_scoped_runtime_from_current_thread_runtime() {
        let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("test daemon app should bootstrap");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime should build");

        let result = runtime
            .block_on(async { app.block_on_relay_future(async { Ok::<_, DaemonError>(()) }) });

        result.expect("scoped relay runtime should complete");
    }

    /// The kernel runs without `RUST_MIN_STACK`: relay futures (peer requests, Vault
    /// credential transfers) must run on the kernel runtime stack on every path.
    #[cfg(target_os = "linux")]
    #[test]
    fn relay_future_runtimes_use_the_kernel_runtime_stack() {
        use crate::test_support::{current_thread_stack_size, rerun_without_min_stack};

        let test = "app::relay_runtime::tests::relay_future_runtimes_use_the_kernel_runtime_stack";
        if !rerun_without_min_stack(test) {
            return;
        }
        let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("test daemon app should bootstrap");
        let stacks = |app: &DaemonApp| {
            app.block_on_relay_future(async {
                let worker = tokio::spawn(async { current_thread_stack_size() })
                    .await
                    .expect("worker task should finish");
                Ok::<_, DaemonError>((current_thread_stack_size(), worker))
            })
            .expect("relay future should complete")
        };

        let (_, worker) = stacks(&app);
        assert!(
            worker >= KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "no-runtime worker stack is {worker}"
        );

        let current = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime should build");
        let (scoped, worker) = current.block_on(async { stacks(&app) });
        assert!(
            scoped >= KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "scoped relay thread stack is {scoped}"
        );
        assert!(
            worker >= KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "scoped relay worker stack is {worker}"
        );
    }
}
